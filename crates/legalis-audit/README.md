# legalis-audit

Audit trail and decision logging for Legalis-RS.

## Overview

`legalis-audit` provides comprehensive audit logging for legal decisions, enabling accountability, compliance reporting, and decision replay for legal systems.

## Features

- **Tamper-evident Audit Trail**: SHA-256 hash-chained records (canonical encoding of every field)
- **Decision Recording**: Full context capture for each decision
- **Compliance Reports**: Generate reports for regulatory requirements
- **Query Interface**: Search by statute, subject, time range
- **Integrity Verification**: Detect tampering or corruption

## Usage

```rust
use legalis_audit::{
    AuditTrail, AuditRecord, EventType, Actor,
    DecisionContext, DecisionResult,
};
use uuid::Uuid;

// Create audit trail
let trail = AuditTrail::new();

// Record a decision
let record = AuditRecord::new(
    EventType::AutomaticDecision,
    Actor::System { component: "eligibility-engine".to_string() },
    "adult-rights".to_string(),
    subject_id,
    DecisionContext::default(),
    DecisionResult::Deterministic {
        effect_applied: "Full legal capacity".to_string(),
        parameters: HashMap::new(),
    },
    None,
);

trail.record(record)?;

// Query records
let records = trail.query_by_statute("adult-rights")?;
let recent = trail.query_by_time_range(start, end)?;

// Verify integrity
match trail.verify_integrity() {
    Ok(true) => println!("Audit trail intact"),
    Ok(false) => println!("Integrity check failed"),
    Err(e) => println!("Tamper detected: {:?}", e),
}

// Generate compliance report
let report = trail.generate_compliance_report()?;
```

## Event Types

| Type | Description |
|------|-------------|
| `AutomaticDecision` | System-made deterministic decision |
| `DiscretionaryReview` | Decision requiring human review |
| `HumanOverride` | Human override of automatic decision |
| `Appeal` | Appeal or review request |
| `StatuteModified` | Statute was changed |
| `SimulationRun` | Simulation execution |

## Decision Results

| Result | Description |
|--------|-------------|
| `Deterministic` | Automatic decision with effect |
| `RequiresDiscretion` | Needs human judgment |
| `Void` | Invalid due to logical error |
| `Overridden` | Human override applied |

## Integrity Features

- **Record Hashing**: each record's hash is SHA-256 (`sha256:` prefix) over a
  canonical encoding of all its fields, so a change to any field shows.
- **Hash Chain**: each record carries the hash of the previous one; the trail
  checks the chain and the stored head, so removed or reordered records show.
- **Chain Validation**: `AuditTrail::verify_integrity` reports storage faults
  (for example an unreadable JSONL line, with its line number), a broken link
  or a head mismatch as `AuditError::TamperDetected`.

A hash chain shows a change only to someone who kept an earlier head: anyone
who can rewrite the whole log can recompute every hash. Anchor or sign the head
(see the `integrity` modules) where that matters.

### Upgrading from 0.1.6

0.1.6 used a 31-multiplier polynomial hash, which is not cryptographic.
Such records are reported as legacy (`AuditError::is_legacy_hash`).
`AuditTrail::verify_integrity_legacy_v016` checks an old trail;
`legalis_audit::chain::migrate_chain`, `AuditTrail::migrate_chain_into` and
`storage::jsonl::migrate_jsonl_file` re-seal it with SHA-256 after verifying it.
`storage::jsonl::repair_jsonl` splits joined lines and quarantines torn ones.

## Storage

| Back end | Notes |
|----------|-------|
| `MemoryStorage` | appends under one lock |
| `JsonlStorage` | file lock, one write per record, `fsync`; refuses to append after a torn line until repaired |
| `SqliteStorage` | Pure Rust (oxisql-sqlite-compat); versioned schema with a sequence column; works inside async code |
| `PostgresStorage` | oxisql-postgres; TLS required unless clear text is chosen explicitly (`PostgresConnectOptions`, or `sslmode=disable` in the connection string) |
| `EncryptedStorage` | legalis-crypto XChaCha20-Poly1305 envelope bound to the record id |
| `S3Storage` | one versioned object per record, written with a conditional put (`If-None-Match: *`) so two writers never take the same position; opening lists and reads the bucket, so a reopened store recovers its records and chain; an unknown put outcome is reported as such and re-read (feature `blob-s3`). 0.1.6 kept records in a `HashMap` and never contacted S3 |
| `PartitionTolerantStorage` | per-node logs with vector clocks and chained entry hashes, pulled from member nodes over an authenticated `legalis_core::transport`; heartbeat failure detector on an injected clock; entries wait until what their origin had seen has arrived; no quorum operations (`quorum_reads` / `quorum_writes` are refused); writes stay available during a partition and all nodes converge on the same records and order afterwards (writes on both sides fork the trail's chain, see `verify_replicated_history`). 0.1.6 was one in-process map with a manual flag |
| `AppendOnlyStorage` | `fsync`ed JSON lines; opening verifies the whole chain across rotated segments; a log holds exactly one chain (use one log per tenant), which several writers can share; `repair_torn_tail` for interrupted writes; signed `LogCheckpoint`s show a log that was cut off. Logs of 0.1.6 are read with `read_legacy_v016`; 0.1.6 opened edited logs without notice and overwrote rotated segments after a restart |
| `TieredStorage` | in memory, in chain order; cold records are gzip-compressed; reads are counted; `scale::MultiTierStore` keeps the tiers in separate back ends |

Feature `postgres` (default) enables the PostgreSQL back end; `net` (default)
links legalis-net; `blob-s3` (default: S3 report delivery) and
`opentimestamps` (default: Bitcoin anchoring) add no dependency
(`blob-s3` also enables `S3Storage`); `kafka`,
`kinesis`, `nats`, `mqtt` and `ipfs` enable the matching legalis-net
transports.

## Report Delivery

`delivery::ReportDeliverer` (and the 0.1.6 entry point
`DeliveryService::deliver`) delivers report files for real and reports
success only after the receiver accepted them:

| Destination | What happens |
|-------------|--------------|
| Local file | the file is written |
| E-mail | SMTP submission with the report attached; TLS required (STARTTLS, or implicit TLS on port 465); the sender is configured with `with_email_sender` or is the SMTP user name when that is an address, otherwise "not configured" |
| S3 | SigV4-signed `PutObject` (feature `blob-s3`); a custom endpoint is addressed path-style |
| Webhook | the report as the body with the configured method (`GET` is refused), headers and authentication; optionally HMAC-signed (`with_webhook_signing_secret`) |
| Slack | an incoming-webhook message with name, size and SHA-256 of the report, and the report text inline when it is UTF-8 and short; incoming webhooks cannot carry files |
| Teams | an Adaptive Card to a Workflows webhook, with the same inline rule |

Failures that cannot have delivered anything are retried
(`retry_attempts`, `retry_delay_seconds`); a delivery whose outcome is unknown
(connection lost after the report was sent) is reported as such and never
retried. Reports can be gzip-compressed and encrypted under a passphrase
(Argon2id and XChaCha20-Poly1305, `delivery::envelope`; the receiver uses
`decrypt_report`). `encrypt` without a key is an error; 0.1.6 sent the plain
report and returned plain bytes as "encrypted".

## Integrations

All of these need the feature `net` to send; formatting works without it. A
send succeeds only after the service accepted the data, and a request whose
answer was lost is reported as "outcome unknown". Credentials and endpoints
that are missing are "not configured" errors. In 0.1.6 none of them sent
anything.

| Module | What is sent |
|--------|--------------|
| `siem::SyslogSender` | syslog (RFC 5424), CEF or LEEF over UDP, TCP or TLS. Syslog has no acknowledgement: success means the operating system took the data |
| `splunk` | batches to the HTTP Event Collector, optionally waiting for indexer acknowledgement |
| `newrelic` | Event API and Log API, gzip; entries that New Relic would silently drop (too old, too long) are refused before sending |
| `servicenow` | incidents and table rows; a row counts only when the table kept the audit columns |
| `jira` | issues of the REST API v3, singly or in bulk with the outcome of each |
| `webhook::WebhookNotifier` | signed `POST` per record with retries and one event id; outcomes via `deliver` / `outcomes` |
| `notifications::NotificationSender` | anomalies to Slack and Teams |
| `realtime_alert::AlertDispatcher` | alerts to the log, Slack, webhooks, e-mail and registered functions, with the outcome of each channel |
| `telemetry::OtlpExporter` | records as spans and counters as metrics to an OpenTelemetry collector (OTLP/HTTP, JSON) |

`distributed::sync::SyncManager` verifies the records of a peer and stores them
in a replica before it acknowledges them. The caller carries its messages;
`distributed::replication` brings its own transport and continues by chain
hash.

## Merkle Trees and Pseudonyms

`integrity::MerkleTree` follows RFC 6962 (SHA-256) over the recomputed record
hashes. Check a proof with `MerkleProof::verify_record_against(record, root)`
and a root you trust; `MerkleProof::verify` cannot check anything and is
deprecated. Trees and proofs of 0.1.6 (a 64-bit checksum) never verify.

`retention::Pseudonymizer` makes keyed pseudonyms (HMAC-SHA256). Without a key,
`MinimizationStrategy::Pseudonymize` redacts the field; the pseudonyms of 0.1.6
were an unkeyed checksum and could be reversed by guessing.

## Blockchain Anchoring

`integrity::blockchain` anchors the Merkle root (RFC 6962, SHA-256) of a batch
of records and gives every record an inclusion proof. `OtsAnchorer` submits
the root to OpenTimestamps calendars (Bitcoin); `EthereumAnchorer` sends it in
the calldata of a signed transaction after checking the node's chain id. New
anchors have 0 confirmations. `AnchorVerifier` checks the record binding
(recomputed record hash and inclusion proof) and then the chain: the `.ots`
proof against block headers from Esplora / Bitcoin Core sources, or the
Ethereum receipt, calldata, sender and depth. The header sources (and the
Ethereum node) are trusted to report the chain; configure independent sources
where it matters. `SimpleBlockchainAnchorer` contacts no chain and its anchors
are not anchored; 0.1.6 gave them a made-up transaction hash and full
confirmations, and `BlockchainAnchor::verify` accepted them. Those anchors are
now refused. `AnchorRegistry` counts an anchor only after
`AnchorRegistry::verify_anchors` checked it in this process; an anchor's own
confirmation count is only its statement.

## Proofs About the Trail

`privacy::zkp` makes proofs bound to the operator's signing key (hybrid
Ed25519 + ML-DSA-65 by default); the verifier pins the public key.
Count-range, value-membership and compliance proofs (`prove_count_range`,
`prove_attribute_membership`, `prove_compliance_with` over the counts in
`COMPLIANCE_ATTRIBUTES`) are zero-knowledge proofs from `legalis_crypto::zk`
(Pedersen commitments, sigma protocols, Bulletproofs) over values the operator
commits to and signs. Integrity and existence proofs are signed attestations
plus Merkle inclusion proofs over blinded record leaves: they hide record
contents but are not zero-knowledge proofs of the chain's validity. Proofs
carry no verifier nonce and can be replayed; their soundness (not their
privacy) rests on discrete logarithms and is not post-quantum. 0.1.6 proofs
were unkeyed 64-bit hashes that verified for anyone; they never verify now,
and `prove_compliance` without a predicate is an error.

## Evidence and Archives

`evidence` hashes packages with SHA-256 over every field and seals them with a
signature (`seal_with`, checked by `verify_seal` against trusted keys); chain
of custody entries are linked by SHA-256 link digests and can be signed by
their custodians (`add_signed_entry`, `validate_with`); forensic images are
hashed from the file and compared with the recorded SHA-256 (MD5 and SHA-1
are compared too, but never suffice alone). `EvidenceExportWorkflow::export_bytes`
writes JSON, legal text, PDF (feature `pdf`) or ZIP with a SHA-256 manifest,
optionally gzip-compressed and encrypted to a recipient's hybrid X25519 +
ML-KEM-768 key. In 0.1.6 the "signature" was any text, custody validation
checked only the order of timestamps, `mark_verified` read nothing and PDF and
ZIP exports were placeholder strings.

`archival` names each archive file by its id, stores the SHA-256 of the file
and can sign the archive index (`ArchiveManager::with_signing_key`,
`open_verified`); 0.1.6 used a forgeable polynomial checksum, and two archives
made in the same second overwrote each other. Several managers can archive
into one directory: each change reads the index again under a lock file and
refuses one that is older than it knows or lost its signature. 0.1.6 indexes are read and
migrated (`migrate_legacy_hashes`, `sign_existing_index`).

`integrity::multiparty` is a k-of-n approval of record sets: each party signs
with its own legalis-crypto key (post-quantum by default) a quorum share over
the RFC 6962 root of the records (each record's own hash is recomputed), and
verification is legalis-crypto's quorum verification (a party counts once,
only registered keys count). It is a quorum of independent signatures, not a
threshold signature. In 0.1.6 a "signature" was the string `sig_<party>_<hash>`
and the records digest a 64-bit polynomial.

`quantum::SignedHybridProof` (`AuditTrail::quantum_seal_signed`) and
`autonomous::SignedAttestation` (`AttestationEngine::attest_records_signed`)
sign with a post-quantum legalis-crypto key, SLH-DSA for example (a classical
one is refused), and verify against a `TrustStore`. Prefer them to `HybridProof` and the signed
`ComplianceAttestation`, whose hash-based signature is this crate's own
construction with one-time leaves: a `QuantumKeyStore` restored from an older
copy reuses leaves, which lets others forge. If you keep using the store, sign
with `QuantumKeyStore::sign_next_with`, which saves the advanced state before
it signs. `HybridProof::verify` trusted the key inside the proof; it is
deprecated and always `false`.

`integrity::timestamp::TsaTimestamper` obtains RFC 3161 time-stamp tokens from
a time-stamp authority through legalis-net (nonce, CMS signature, the TSA
certificate's path to trust anchors you configure, valid at `genTime`), and
`TimestampToken::verify_with` re-verifies a stored token for its record. The
TSA's certificates are checked for revocation when the verifier was built with
a revocation policy and CRLs; `VerifiedRecordTimestamp::revocation` reports the
status (`NotChecked` without a policy, no OCSP). 0.1.6 self-issued
base64 text and accepted any non-empty token.

`distributed::consensus` decides record proposals by majority voting with
signed votes of registered members (one vote per member, a changed vote is
refused); `distributed::raft` replicates records with Raft (leader election,
log replication, durable term / vote / log, authenticated transports only).
Paxos and PBFT are not implemented: a manager configured for them returns a
not-implemented error. 0.1.6 named all four algorithms but ran one unsigned tally
that counted a voter as often as it voted.

`integrity::sealed` signs a sealed log with a legalis-crypto key (hybrid
Ed25519 + ML-DSA-65 by default) over the RFC 6962 root of the records (each
record's hash recomputed) and every metadata field; only the public key is
stored. A seal is authenticated against a key you trust
(`SealedLog::verify_with`, `verify_with_key`, `SealManager::verify_seal`);
`verify_integrity` checks consistency only, since anyone can seal records with
a key of their own. In 0.1.6 the "public key" was the private key itself and
the signature a formatted string; such seals are refused.

`forensic::ForensicExporter` builds packages with an RFC 6962 Merkle root and
a real chain check (`chain_verified` is false for tampered, reordered or
unanchored records). `export_with` adds RFC 3161 time-stamps over the package
content (`Rfc3161PackageTimestamper`, feature `net`), the exporter's signature
and witness signatures; `export` gives an unsigned package. Metadata comes from
the caller (`EvidenceMetadata::for_records`); the 0.1.6 functions
`export_forensic_json` / `export_forensic_xml`, which invented the contact,
authority and legal basis, return an error (use `export_forensic_json_package`
/ `export_forensic_xml_package`). Admissibility is for a court to decide.

`privacy::homomorphic` is Paillier encryption from `legalis_crypto::paillier`
(3072-bit modulus by default, fresh randomness per encryption, overflow-checked
decryption). It is not post-quantum. 0.1.6 used the fixed primes 67 and 71,
encrypted deterministically and decrypted wrongly; its keys and ciphertexts
still deserialize but refuse every operation.

`async_batch::AsyncBatchWriter::with_storage` appends buffered records to a
storage in batches on one hash chain; `flush` returns once they are stored, and
a failed write keeps the records buffered. 0.1.6 cleared the buffer without
writing anything; its storage-less constructor now refuses records.

`distributed::DistributedAuditManager::connected` replicates audit trails over
a `legalis_core::transport` (TCP in signed mode or with TLS client
certificates; unauthenticated transports only with an explicit opt-in): a node
pulls a member's trail into a replica store, verifying every record hash and
link before storing it, and heartbeats report each node's head
(`distributed::replication`). 0.1.6 kept a local list of nodes with a made-up
address and performed no I/O.

`custody` hashes custody records with SHA-256 over a canonical encoding of
every field and links each to the previous one; `sign_with` signs a record
with a legalis-crypto key (hybrid Ed25519 + ML-DSA-65 by default) and
`verify_integrity_with` checks every signature against the custodians' keys
(`CustodianKeys`). 0.1.6 used a 31-multiplier hash that left out the
location and notes, and stored any string as a "signature"; 0.1.6 chains are
recognised by `verify_legacy_v016` and re-sealed by `migrate_v016`.

`integrity::witness` signatures are legalis-crypto signatures over a
canonical statement of the record (its id and hash), the witness and the
time; `verify` checks the signature and the record, `verify_with` also
requires the witness's registered key (`WitnessKeys`), and notarization
policies count distinct witnesses. 0.1.6 "signatures" were base64 text and
`verify` accepted any non-empty strings.

`privacy::selective_disclosure` commits to each field with a salted SHA-256
commitment whose salt is derived from a secret key of at least 32 bytes
(HMAC-SHA-256), and `verify_disclosure` checks every opening;
`sign_record` / `disclose_signed` / `verify_signed_disclosure` give signed
disclosures through `legalis_crypto::commit`. 0.1.6 used an unsalted 32-bit
hash that anyone could brute-force and ignored the proofs.

## Integrations

`datadog::DatadogExporter::send_logs` posts records to the Datadog Logs intake
(`/api/v2/logs`, header `DD-API-KEY`, gzip through oxiarc-deflate, batches of
at most 1000 entries and 5 MB) and `send_metrics` posts series to
`/api/v1/series`; a send counts only after `202 Accepted`, nothing is retried
automatically and a lost answer is reported as an unknown outcome.
`elasticsearch::ElasticsearchClient` indexes through `/_bulk` and reports
every refused item, installs a composable index template and runs searches.
Both are TLS-only through legalis-net (Elasticsearch accepts plain HTTP on
explicit request); an empty key is a not-configured error. 0.1.6 only
formatted JSON and NDJSON.

## Figures and Actions (0.1.7)

Nothing is reported as done or measured unless it was:

- `AutonomousComplianceEngine` and `IncidentResponder` carry out alerts,
  tickets and playbook steps only through the `Notifier`, `TicketClient` or
  `ResponseExecutor` you give them.
- `Watchdog` judges measured figures (`/proc` on Linux, your
  `SystemMetricsSource`, requests you report) and recovers only through a
  `RecoveryHandler`.
- `DifferentialPrivacy` never releases the true value; `sum_query` and
  `average_query` clamp to `[0, 1]` (use `DpSession` for other bounds and a
  budget), and `histogram_query` suppresses rare keys.
- GDPR and SOX exports need an `OrganisationProfile`
  (`export_with_profile`). HIPAA and SOX integrity statements come from
  verifying the hash chain.
- `SamplingVerifier` checks a random sample only; `ParallelVerifier` checks
  every record.

## Compliance Reports, Regulatory Submission and Anomaly Detection

The HIPAA, SOX and ISO 27001 reports (`compliance`) classify records only
by what the records and your policies say: PHI access needs the record
metadata `phi=true` or a statute listed in `HipaaPolicy`; every external
actor's record counts as a disclosure unless it says `phi=false`;
disclosure purposes come from `disclosure_purpose` (`Unknown` when absent, and
treatment / payment / operations disclosures are left out of the
accounting), SOX financial decisions need `sox_financial=true` or a statute
in `SoxPolicy`, and segregation of duties needs conflicting duties in the
policy (one user, one transaction, both duties). The CCPA reports need a
`CcpaPolicy` (purpose, retention period, deletion exemptions) and opt-outs a
`CcpaOptOutRegister`: the `*_with` functions and deletion requests are refused
as not configured without them, and the deprecated 0.1.6 access report and
opt-out say "Not configured" / "Not processed". ISO 27001 integrity is the hash-chain check of the records
from the start of the log (or from a trusted anchor hash),
retention compliance needs a `RetentionPolicy` (without one it is `false`),
and each control is derived from evidence ("Not assessed" when there is
none). Before 0.1.7 these reports assumed their answers.

`regulatory_automation::SubmissionApi` sends submissions through a
`SubmissionTransport`. The built-in profiles (`sec-edgar`, `gdpr-dpa`,
`hhs-ocr`) have no URL, and no regulator's own filing system is
implemented: `HttpSubmissionTransport` (feature `net`) speaks a small
HTTPS JSON protocol to a gateway you configure. Without a transport,
`submit` is "not configured"; receipts carry the receipt number the gateway
issued, and `confirm_submission` succeeds only when the regulator reports
the submission accepted. XBRL content is an XBRL 2.1 instance over a
bundled private taxonomy (`submission_api::xbrl`), with the reporting
entity (CIK, LEI or another scheme) taken from the submission metadata. It
is not an SEC EDGAR filing (EDGAR takes Inline XBRL with the US-GAAP / DEI
taxonomies).

`ml_anomaly::MLAnomalyDetector` combines a z-score check with a real
Isolation Forest (Liu, Ting and Zhou 2008), Local Outlier Factor (Breunig et
al. 2000) and a one-class SVM (nu-OCSVM, RBF kernel, LIBSVM's solver), fitted
in `train` on standardised features with a seeded random source
(`MLModelOptions`). The LOF and the SVM are tested against scikit-learn
1.8.0. Before 0.1.7 the forest and the LOF were distance heuristics and
the SVM flag did nothing.

## CLI Integration

```bash
# Generate audit report
legalis audit input.legalis --output report.json

# Verify audit trail integrity
legalis audit --verify trail.json
```

## License

Apache-2.0
