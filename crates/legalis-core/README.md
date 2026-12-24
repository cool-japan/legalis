# legalis-core

Core types and traits for the Legalis-RS legal framework.

## Overview

This crate provides the foundational type definitions that represent legal concepts in the Legalis-RS system. The central philosophy is encoded in the `LegalResult<T>` type, which explicitly distinguishes between computationally derivable outcomes and those requiring human judgment.

## Key Types

### LegalResult<T>

The core algebraic data type representing legal judgment outcomes:

```rust
pub enum LegalResult<T> {
    // Automatically derivable (age checks, income limits, deadlines)
    Deterministic(T),

    // Requires human interpretation ("reasonable cause", "public welfare")
    JudicialDiscretion {
        issue: String,
        context_id: Uuid,
        narrative_hint: Option<String>,
    },

    // Logical inconsistency in the law itself
    Void { reason: String },
}
```

### Statute

Represents a legal article with preconditions and effects:

```rust
pub struct Statute {
    pub id: String,
    pub title: String,
    pub preconditions: Vec<Condition>,
    pub effect: Effect,
    pub discretion_logic: Option<String>,
}
```

### Condition

Represents legal preconditions:

```rust
pub enum Condition {
    Age { operator: ComparisonOp, value: u32 },
    Income { operator: ComparisonOp, value: u64 },
    HasAttribute { key: String },
    AttributeEquals { key: String, value: String },
    And(Box<Condition>, Box<Condition>),
    Or(Box<Condition>, Box<Condition>),
    Not(Box<Condition>),
    Custom { description: String },
}
```

### LegalEntity Trait

Interface for entities subject to legal rules:

```rust
pub trait LegalEntity: Send + Sync {
    fn id(&self) -> Uuid;
    fn get_attribute(&self, key: &str) -> Option<String>;
    fn set_attribute(&mut self, key: &str, value: String);
}
```

### Typed Attributes System

Legalis-Core provides a type-safe attribute system to replace error-prone string parsing with strongly-typed values:

```rust
use legalis_core::{TypedEntity, AttributeValue, AttributeError};
use chrono::NaiveDate;

// Create a typed entity
let mut person = TypedEntity::new();

// Set typed attributes (compile-time type safety)
person.set_u32("age", 25);
person.set_u64("income", 50000);
person.set_bool("is_citizen", true);
person.set_string("name", "Alice");
person.set_date("birth_date", NaiveDate::from_ymd_opt(1999, 1, 15).unwrap());
person.set_f64("tax_rate", 0.15);

// Get typed attributes (no parsing errors)
assert_eq!(person.get_u32("age").unwrap(), 25);
assert!(person.get_bool("is_citizen").unwrap());

// Type safety - this will return an error
assert!(person.get_u32("name").is_err()); // name is a String, not u32
```

**Supported Types:**
- `u32`, `u64`, `i64` - Integer values
- `bool` - Boolean flags
- `String` - Text values
- `NaiveDate` - Date values
- `f64` - Floating point numbers
- `Vec<String>` - String lists

**Backward Compatibility:**
`TypedEntity` implements `LegalEntity` trait and automatically parses string values:

```rust
let mut entity = TypedEntity::new();

// Old string-based code still works
entity.set_attribute("age", "30".to_string());

// New typed code can read the parsed value
assert_eq!(entity.get_u32("age").unwrap(), 30);

// String retrieval also works
assert_eq!(entity.get_attribute("age").unwrap(), "30");
```

## Usage

### Basic Entity (String-based)

```rust
use legalis_core::{Statute, Condition, Effect, EffectType, ComparisonOp, BasicEntity};

// Create a statute
let statute = Statute::new(
    "adult-voting-rights",
    "Adult Voting Rights",
    Effect::new(EffectType::Grant, "Right to vote in elections"),
)
.with_precondition(Condition::Age {
    operator: ComparisonOp::GreaterOrEqual,
    value: 18,
});

// Create an entity (string-based)
let mut citizen = BasicEntity::new();
citizen.set_attribute("age", "25".to_string());
citizen.set_attribute("citizenship", "JP".to_string());
```

### Typed Entity (Type-safe)

```rust
use legalis_core::{TypedEntity, Statute, Condition, Effect, EffectType, ComparisonOp};

// Create an entity (type-safe)
let mut citizen = TypedEntity::new();
citizen.set_u32("age", 25);                // No string conversion needed
citizen.set_string("citizenship", "JP");   // Explicit type

// Both BasicEntity and TypedEntity implement LegalEntity trait
// and work seamlessly with the rest of the framework
```

## Shared Legal Utilities

Modules that jurisdiction, simulation, diff and porting crates use instead
of their own approximations:

- `period`: calendar months and years with an explicit end-of-month rule;
  statutory periods under named rule families (Japanese Civil Code arts.
  138-143, BGB §§ 187-193, AO § 108, Regulation (EEC, Euratom) No 1182/71
  art. 3, CPR rr. 2.8 and 2.10), forward and backward, with an injected
  business-day calendar; common-law clear days; ages under the Japanese Act
  on the Calculation of Ages, BGB § 187(2), the Family Law Reform Act 1969
  s. 9 and *Re Shurey*. Periods in hours are not modelled.
- `effective_table`: values valid on `[from, until)` with a source citation
  per entry; overlapping entries are rejected, and a date before the first
  entry, in a gap, after the last entry or beyond the date the table is
  known through is a typed error, never the nearest value.
- `money`: exact `Decimal` (i128 units, up to 30 places), `Ratio` for
  shares, `Money` with ISO 4217 minor units, rounding modes named after the
  rules that prescribe them (Regulation 1103/97 art. 5, Japanese cash
  payment and national-claims rounding, IEEE 754), allocation whose parts
  sum exactly to the total.
- `text`: NFC / NFKC, full case folding, the compatibility caseless
  matching key, width and kana folding, Levenshtein and OSA distances over
  characters or grapheme clusters, TF-IDF and BM25 over an injectable
  tokenizer (UAX #29 words or character n-grams).
- `transport`: a `Transport` trait for framed messages to named peers, an
  in-process hub and a TCP implementation with size limits, timeouts and
  acknowledged delivery; TLS through legalis-net with the
  `transport-tls` feature. Every envelope says whether its sender name is
  authenticated. TCP takes an explicit mode at bind: signed (each peer's
  legalis-crypto public key registered; a signed handshake and signed
  frames and acknowledgements, hybrid Ed25519 + ML-DSA-65 by default),
  TLS client certificates, or unauthenticated (names are claims). The
  signed mode authenticates but does not encrypt: plain TCP content is
  readable on the path.
- `distributed`: statute replication between nodes over a `Transport`
  (only from authenticated members of a node's membership; shard servers
  serve only their coordinators),
  vector-clock conflict resolution (manual conflicts are reported and
  queued), gossip with uniformly random peers and push-pull anti-entropy,
  and sharded entailment (in process or over a transport) whose complete
  result equals the single-node `EntailmentEngine`; late and failed shards
  are reported, never dropped silently.
- `decentralized_registry`: statute CIDs (CIDv1, raw, sha2-256 over the
  canonical JSON-LD block), verified block exchange, replication through an
  IPFS (Kubo) node with the `ipfs` feature, and a Kademlia DHT for finding
  providers (permissioned: only authenticated senders are heard, and only
  a sender's own announced address is bound to its name). Unauthenticated
  senders are refused everywhere unless an
  `insecure_trust_claimed_sender_names` opt-in is set; see the module
  documentation.

- `applicability`: whether a statute applies in an evaluation context:
  in force on the current date, every precondition true, no exception
  true, with the reason when it does not apply and `Undetermined` (naming
  what is missing) instead of a guess. `EntityContext` and `StateContext`
  adapt a `LegalEntity` or a simulation state.
- `formal_methods`: Coq, Lean 4, TLA+, Alloy and SMT-LIB export of the
  same translation of conditions (a condition means "evaluates to true",
  with the engine's short-circuit rules and missing facts neither true nor
  false). The tests check SMT-LIB scripts with the OxiZ solver against the
  engine and type-check Lean output with the OxiLean kernel. Lean, Coq,
  TLA+ and Alloy have no real arithmetic here: `Calculation`, `Threshold`
  and `Fuzzy` become declared opaque predicates there, as do `Temporal`
  with a non-zero rate and `Custom` in every target; the `try_export_*`
  methods report what is not exact.
- `blockchain_verification`: statute proofs over the canonical content
  digest, RFC 6962 Merkle batch proofs with inclusion proofs, and (with the
  `ethereum` feature) anchoring digests in Ethereum transactions and
  verifying such anchors through a JSON-RPC node, which is trusted for the
  chain it reports. Without that feature nothing is written to a chain.
- `zkp`: zero-knowledge proofs that private integers satisfy an `Age`,
  `Income` or `ResidencyDuration` condition (with `And` / `Or` / `Not`),
  built on legalis-crypto's commitments, sigma protocols and Bulletproofs
  range proofs. SNARK, STARK, Groth16 and PLONK are refused as
  unsupported. The proofs are not post-quantum; check them against an
  issuer's commitments for them to say anything about the real value.
- `compact`: interned, memory-compact statutes that convert back with every
  field.
- `subsumption` / `amendment`: `Statute::subsumes` decides exactly whether
  a statute applies wherever another does (preconditions, exceptions,
  period of validity; undecidable conditions are reported by
  `check_subsumption`); `amendment_diff` lists every change between two
  versions, aligning preconditions and exceptions.
- `transactions`: `Transaction::commit_to` applies operations to a
  `StatuteStore` (the registry or a map) atomically with an undo log;
  `BatchProcessor::execute_on` rolls a batch back on failure.
- `smart_contract`: statutes compiled to Solidity, TEAL, WebAssembly
  binaries, Untyped Plutus Core validators for Cardano (text and `flat`
  bytes), ink! and Solana source (numeric, attribute and date conditions
  only; no gas estimate). The tests run the WebAssembly, TEAL and Plutus
  output and check every target against `applicability::assess`.
- `oracle`: feeds answer the evaluation engine's questions; `oracle::abi`
  decodes Chainlink, API3 and Band results; with the `oracle` feature
  `oracle::fetch` reads values from HTTP JSON sources, on-chain feeds
  through an Ethereum node and IPFS (with `ipfs`), checking freshness
  against the source's own time.
- `contradiction`: two statutes contradict when their effects conflict
  (Grant/Revoke, Obligation/Prohibition on the same subject) and some
  context makes both apply; decided exactly, with a witness, and
  undecidable pairs are listed. `SubsumptionAnalyzer` decides precondition
  entailment the same way.
- `pattern`: `Pattern` conditions are regular expressions (bounded size,
  linear-time matching); invalid patterns are errors.
- `recurrence`: `RecurrencePattern` rules, including five-field cron
  expressions and a day-level subset of RFC 5545 `RRULE`s as `Custom`
  patterns; exact next-occurrence search.
- `forward_chaining`: statutes fire on a working memory of attributes and
  their effect parameters become facts, with provenance, conflicts and
  conclusions defeated by later facts reported.
- `workflows`: eligibility (every missing attribute listed, exceptions
  honoured) and compliance of an action (statutes name the actions they
  govern in the effect parameter `action`).
- `llm_interpretation` / `finetuned_llm`: LLM queries through an
  `LlmBackend` with a SHA-256-keyed cache; with the `llm-http` feature an
  OpenAI-compatible chat-completions back end (`llm_backends`); fine-tuning
  datasets as chat-format JSONL.
- `simd_eval`: batch age and income comparisons on SIMD vectors (`wide`)
  with packed bit masks.
- `gpu_offload`: a `GpuBackend` seam for application GPU back ends; there
  is none in this crate, and batches run on the CPU path.
- `formats::SchemaMigration`: rewrites JSON-LD and XML documents of format
  version 1 (0.1.6) as version 2.

## Design Philosophy

The explicit separation of `Deterministic` and `JudicialDiscretion` outcomes is intentional. It serves as a safeguard against "AI theocracy" - the system explicitly acknowledges areas where human judgment is irreplaceable and must not be automated away.

## License

Apache-2.0
