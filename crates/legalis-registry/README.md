# legalis-registry

Statute registry and collection management for Legalis-RS.

## Overview

`legalis-registry` provides an in-memory registry for collections of legal statutes with versioning, tagging and jurisdiction indexes, optional SQLite / PostgreSQL storage, and integration modules.

## Features

- **In-Memory Storage**: Fast statute storage with full CRUD operations
- **Versioning**: Track multiple versions of the same statute
- **Tag-Based Organization**: Organize statutes with flexible tagging
- **Jurisdiction Indexing**: Quick lookup by jurisdiction
- **Search**: Find statutes by ID, tags, or jurisdiction

## Usage

```rust
use legalis_core::{Effect, EffectType, Statute};
use legalis_registry::{Pagination, StatuteEntry, StatuteRegistry, StatuteStatus};

let mut registry = StatuteRegistry::new();

let statute = Statute::new(
    "adult-rights",
    "Adult Rights",
    Effect::new(EffectType::Grant, "Full legal capacity"),
);
registry.register(
    StatuteEntry::new(statute, "US")
        .with_status(StatuteStatus::Active)
        .with_tag("civil-rights"),
)?;

// A new version keeps status, tags, dates and metadata.
let amended = Statute::new(
    "adult-rights",
    "Adult Rights (amended)",
    Effect::new(EffectType::Grant, "Full legal capacity"),
);
let version = registry.update("adult-rights", amended)?;
assert_eq!(version, 2);

let us = registry.query_by_jurisdiction("US");
let civil = registry.query_by_tag("civil-rights");
let first = registry.get_version("adult-rights", 1)?;
let page = registry.list_paged(Pagination::new(0, 20));
```

## API

### StatuteRegistry

| Method | Description |
|--------|-------------|
| `new()` / `with_clock(clock)` | Create an empty registry (optionally with an injected clock) |
| `register(entry)` | Add a statute (`DuplicateId` if the ID exists) |
| `update(id, statute)` | New version of the statute text; everything else carries over |
| `get(id)` / `get_uncached(id)` | Latest version |
| `get_version(id, version)` | A specific version |
| `query_by_jurisdiction(j)` / `query_by_tag(t)` | Index lookups |
| `list()` / `list_active()` / `list_paged(pagination)` | Listings |
| `search(query)` / `search_paged(query, pagination)` | Filtered search |
| `delete(id)` | Remove a statute with its versions |
| `archive_statute(id, reason)` / `unarchive_statute(id)` | Soft delete and restore, with version history |
| `get_dependencies(id)` | Every statute reachable through references |

### Integrations (0.1.7)

- `error::ServiceError` is the error of every integration: a missing
  endpoint, credential or model is `NotConfigured`, a capability this build
  cannot provide is `Unsupported`. Old entry points that return
  `RegistryError` carry it in `InvalidOperation`;
  `RegistryError::is_not_configured()` / `is_unsupported()` recover it.
- `model_provider`: completion and embedding through legalis-net for
  OpenAI-compatible, local OpenAI-compatible, Anthropic and Cohere
  endpoints.
- `crypto_contexts`: the domain-separation context of each signed or
  sealed format of this crate, and `statute_content_digest`.

- `enterprise_security`: LDAP / Active Directory authentication through
  legalis-net (TLS by default), OpenID Connect sign-on (and SAML 2.0 with
  the feature `saml`) in two steps whose session binding the caller keeps,
  an HSM-style client on a legalis-crypto key back end (memory, software
  store, AWS KMS with `kms-aws`, Azure Key Vault with `kms-azure`; PKCS#11
  and AWS CloudHSM are unsupported), HMAC-authenticated tamper-proof log
  entries with signed checkpoints that show when entries were removed from
  the end, and field-level AEAD encryption bound to the field name.

- `graph_db`: a Neo4j backend over the Neo4j HTTP API (Query API v2 or the
  legacy transactional API) through legalis-net: `connect` checks the
  credentials with `RETURN 1`, nodes and edges are written with parameterised
  `MERGE` statements in transactions (an edge between missing nodes is
  rolled back and reported), `execute_cypher` returns the server's rows.
  Bolt URIs (`neo4j://`, `bolt://`) are refused as unsupported, and a
  password over clear-text `http://` needs `allow_clear_text(true)`. `GraphQuery`
  renders Cypher with escaped literals (`to_cypher`) or as a parameterised
  statement (`try_to_statement`).

- `blockchain`: Ethereum anchoring of statute digests and verification of a
  recorded anchor against the chain (`EthereumConnection`, legalis-net's
  EIP-1559 client); NFT transfers taken from the ERC-721 / ERC-1155 transfer
  event of the receipt and only from the owner on record, for a token named
  by network, contract and id (`NftToken`; an id alone is refused when
  several contracts have it); OpenTimestamps
  stamping, upgrade and verification of Bitcoin timestamp records against
  block headers (feature `opentimestamps`; the header sources are trusted for
  the chain); RFC 6962 inclusion proofs over a registry snapshot and
  zero-knowledge statement proofs (legalis-crypto `zk`, not post-quantum
  sound), verified only against keys the verifier registered.

- `ai_features`: extractive summaries (TextRank) by default, or summaries
  from a configured model provider (no key is a `NotConfigured` error);
  tags from metadata plus a naive Bayes model trained on the registry's
  tagged statutes (nothing until trained) or zero-shot from a model; query
  expansion from a SKOS thesaurus (RDF/XML with the feature `skos`) and
  co-occurrence statistics of the registry (nothing without data);
  duplicates by canonical digest and MinHash shingle resemblance over the
  whole statute, semantic only with an embedding model.
- `distributed`: Raft consensus (`raft::RaftNode`: counted votes, log
  replication, commit on a majority of the current term, state persisted
  before replying with `raft_storage::FileRaftStorage`, messages only from
  authenticated cluster members unless the node is started with the
  explicitly insecure `start_insecure_trust_claimed_sender_names`) and signed
  cross-datacenter anti-entropy of the CRDT entries (`dc_sync`: the client
  posts over verified HTTPS, plain HTTP only with `allow_plain_http`; the
  serving side is a request handler the operator mounts on an HTTPS server,
  this crate runs none).

- `federation`: signed federated search over verified HTTPS
  (`FederatedQueryEngine::with_federation`, `FederatedSearchServer` as the
  serving side) and ranking by normalised relevance, trust and recency.
- `api_extensions`: subscription delivery over bounded channels; event
  streams to Kafka, NATS JetStream and Kinesis (features `stream-kafka`,
  `stream-nats`, `stream-kinesis`) or signed webhooks, counted only once
  acknowledged; a gRPC server (feature `grpc`, read-only unless an
  authenticator accepts the caller); SDK generation for eight languages from
  OpenAPI operations.
- `autonomous`: recovery through a `RecoveryExecutor`, scaling through a
  `ScalingBackend` (Kubernetes), least-squares capacity forecasts,
  per-user intrusion baselines, backup verification by restoring the
  backup.
- `vector_search`: embeddings from a configured provider
  (`EmbeddingGenerator`, batched, dimensions checked; no endpoint is
  `NotConfigured`) and a hierarchical navigable small-world index
  (`HnswIndex`, Malkov and Yashunin's algorithm with the neighbour-selection
  heuristic, seeded levels, serialized graph with a format version).
- `version_control`: commit hashes over the whole snapshot and the parents'
  hashes (`verify_commit`, `verify_branch`), commit signatures with
  legalis-crypto keys (hybrid post-quantum by default; `sign_commit_with`,
  `verify_signature`), branch merges by a three-way merge against the merge
  base with field-level conflicts that carry the base value.
- `event_sourcing_v2`: time-travel replay from the registry's version
  snapshots (refused, naming the statute, where content is missing);
  notifications delivered by signed webhook, SMTP, an SMS gateway over
  HTTPS or an in-app inbox and counted only when acknowledged; cold-storage
  archive files (gzip, digest, atomic write) that a new archiver can list
  and restore.
- `StatuteRegistry` measurements: operation counters (`metrics`), a health
  check that verifies index and cache consistency, word-set similarity,
  a bounded lineage store, audit reports in RFC 4180 CSV, escaped HTML or
  text with computed numbers, a compliance dashboard (PII scan, retention
  dry run, failed operations, data-sovereignty violations) and residency
  based access decisions (`sovereignty_decision`).

- `government_import`: `BulkImporter::import_from` reads a file or an https
  source (size limit, bearer token, no redirects) and parses JSON, CSV or
  other delimited tables, legalis-core's statute XML, and acts and bills in
  Akoma Ntoso / LegalDocML. A table or an Akoma Ntoso act states no
  computable conditions; such statutes are marked as needing judgment.
  `Update` and `NewVersion` skip unchanged statutes; batches can be atomic.
- `notifications`: delivery by signed webhook, email, SMS or a custom
  transport, with contacts per user. A notification is sent when every
  channel acknowledged it; `deliveries` and `retry` handle the rest.
- `transaction`: `commit` applies every operation or none and names the one
  that failed.
- `multi_tenant`: a registry per tenant with usage measured on every call and
  quotas (statutes, versions, storage, daily calls) enforced.
- `global_network`: nearest-node routing by measured round-trip times (an
  assumed table only where nothing was measured) and data-sovereignty checks
  that include encryption at rest, as declared per node, and in transit.
- `PiiDetector`: finds email addresses, phone numbers, IP addresses, US and
  Japanese national identity numbers, payment cards and stated dates of
  birth. **It does not find names or postal addresses**, so an empty scan
  does not show that a text is free of personal data. `MaskingStrategy::Hash`
  is a keyed HMAC-SHA-256 pseudonym and needs a key.
- `quantum_safe`: ML-DSA-65, SLH-DSA-SHA2-128s and hybrid signatures over
  statutes (`PqStatuteSigner`), ML-KEM-768 key encapsulation (`KemScheme`),
  and a stateful hash-based signer whose used one-time leaves are recorded
  in a file (`MerkleSigner::create` / `open`). Verification takes the public
  key the verifier trusts (`verify_with_key`); a key carried by the record
  itself is never trusted.

- `migration::FormatMigrator`: converts between bare statute JSON, registry
  entry JSON, statute XML, Akoma Ntoso and CSV; a record the target cannot
  hold unchanged fails instead of losing data.
- `akoma_ntoso` (feature `akoma-ntoso`): Akoma Ntoso 3.0 acts that read as
  text and restore the exact entry; other producers' acts import as text.
- `templates`: JSON, CSV, HTML, Markdown and, with feature `pdf`, PDF reports
  of the declared fields. PDF text beyond printable ASCII needs a TrueType
  font (`set_pdf_font`), which is embedded whole.
- `escalation`: rules on elapsed time, due date, SLA breach, responses and
  rejections; a rule whose fact is not supplied fires nothing and is reported.
- `advanced_search::SemanticSearch`: cosine similarity search over embeddings
  of a configured model; `knowledge_base` research ranks concepts, cases and
  statutes by BM25.

Known limits are listed in TODO.md, "Known gaps".

## Persistent Storage (optional)

The `sqlite` and `postgres` features add `storage::SqliteBackend` and
`storage::PostgresBackend`, both implementing the async
`storage::StorageBackend` trait (`store`, `get`, `get_version`, `list`,
`list_page`, `list_versions`, `delete`, `find_by_jurisdiction`,
`find_by_tag`, `count`). Both are Pure Rust: SQLite goes through
`oxisql-sqlite-compat` (no `libsqlite3`), PostgreSQL through
`oxisql-postgres` / `oxisql-pool` / `tokio-postgres` with rustls. A Tokio
runtime is required.

```rust,ignore
use legalis_registry::storage::{SqliteBackend, StorageBackend};

let backend = SqliteBackend::open("registry.db").await?; // or ::new("sqlite://registry.db?mode=rwc")
backend.store(&entry).await?;
let latest = backend.get("adult-rights").await?;
let page = backend.list_page(0, 50).await?;
```

- The schema is created on open and versioned in `registry_schema_version`;
  a database written by a newer release is refused.
- `SqliteBackend::new` accepts a plain path, `sqlite://path`, `sqlite:path`,
  `:memory:` and `sqlite::memory:`, with the options `mode=rwc` (default),
  `mode=rw` and `mode=memory`; other options (e.g. `mode=ro`) are rejected.
- `PostgresBackend` connects over TLS (`sslmode=require`; certificate and
  host name verified through `legalis_net::TlsOptions`, Mozilla roots by
  default). Clear text only when chosen explicitly:
  `PostgresOptions::new(url).allow_clear_text()` or an `sslmode=disable`
  URL; `sslmode=prefer` is refused because it allows a silent clear-text
  fall-back. `PostgresBackend::connect(PostgresOptions)` sets private roots,
  client certificates and the pool size. Timestamps are stored as
  `TIMESTAMPTZ` (microsecond precision). The integration test runs when
  `LEGALIS_TEST_POSTGRES_URL` names a disposable database.
- Errors are reported as `RegistryError::InvalidOperation`.

## License

Apache-2.0
