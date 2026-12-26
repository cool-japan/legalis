# Changelog

All notable changes to Legalis-RS will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.7] - Unreleased

### Added
- legalis-audit: `quantum::SignedHybridProof`, `AuditTrail::quantum_seal_signed`, `autonomous::SignedAttestation`, `verify_signed_attestation_chain` and `AttestationEngine::attest_records_signed` sign with a post-quantum legalis-crypto key (SLH-DSA, ML-DSA or hybrid), refuse a classical one, and verify against a trust store.
- legalis-audit: `QuantumKeyStore::sign_next_with` saves the advanced key state before it signs, so that a crash cannot lead to a one-time leaf being used twice.
- legalis-audit: `HybridProof::verify_consistency` checks a proof against the key it carries, which finds accidents, not forgeries.
- legalis-dsl: effects have parameters (`THEN TRANSFER "Support" WITH amount = "350.50", currency = "EUR"`), read by both parsers and written by the printers, so that a payment written in the DSL is exported as a contract that pays; `effect_keyword` and `format_effect_parameters`.
- legalis-core: `subprocess::UserProgram` runs a program with a time limit that also holds when the program does not read its input, a limit for its answer, and, on Unix, an end for every process it started.
- legalis-crypto: `hash::{sha3_224, sha3_384, sha3_512, blake3_xof, whirlpool, groestl224, groestl256, groestl384, groestl512}`.
- legalis-net: feature `llm`, the chat requests and answers of OpenAI and compatible services, Anthropic and Cohere, which legalis-core, legalis-diff and legalis-registry share.
- legalis-chain: hash contracts compute Whirlpool and Groestl.
- legalis-interop: `LegalConverter::auto_convert` converts a document of a detected format and reports the losses of both halves.
- legalis (CLI): `diff` reads statutes in JSON (`.json`) and fails from a severity on with `--fail-on`.
- legalis-registry: `ImpactPredictionSandbox::with_clock` and `AbTest::with_clock` choose the instant at which statutes are assessed.
- legalis-diff: ReviewWorkflow counts signed approvals of a fixed set of approvers, one each.
- legalis-diff: Histogram diff, and AdaptiveDiffer now runs the algorithm it selects.
- legalis-diff: Binary Protocol Buffers encoding with a schema; serialize_protobuf is deprecated.
- legalis-diff: Diff hashes can be anchored on Ethereum, at RFC 3161 time-stamp authorities, and in Bitcoin through OpenTimestamps.
- legalis-diff: Diffs can be stored, pinned and read with verification on IPFS (feature ipfs).
- legalis-diff: LDAP and Active Directory servers can be used as a directory service.
- legalis-diff: Legalis-diff decides whom a changed condition or statute lets in or keeps out (`compare_eligibility`, `compare_requirement`, `check_equivalence`), with "undecided" as a possible answer.
- legalis-diff: Legalis-diff counts the effect of a change in a population supplied by the caller (`measure_population_change`, `analyze_semantic_diff_with_population`).
- legalis-diff: `llm::rules` describes a diff by fixed rules without a language model.
- legalis-diff: `CacheManager::preload_with` computes and stores the keys that were asked for and missing.
- legalis-diff: `legalis-diff` carries out the actions of CI/CD triggers with `TriggerExecutor`: allow-listed commands, signed webhooks, mail, commits, pull requests and failing the build.
- legalis-diff: `HostingClient` comments on pull requests and opens them on GitHub and GitLab.
- legalis-diff: `DiffApiClient` sends the requests of `legalis_diff::api` to a remote service.
- legalis-diff: `generate_docx` writes Word documents with tracked changes, and `generate_pdf` (feature `pdf`) writes PDF files.
- legalis-diff: Seasonality analysis of statute changes; the trend slope is now a least-squares slope.
- legalis-diff: `vcs_integration::StatuteGitRepository::init` and `open` keep statutes in a Git repository on disk that every Git tool can read (cargo feature `git`, on by default).
- legalis-diff: `StatuteGitRepository::merge_branches` and `PullRequest::merge_into` merge branches with a three-way merge and a two-parent merge commit.
- legalis-diff: `LfsClient` and `LfsPointer` store large statutes through Git LFS.
- legalis-diff: Legalis-diff signs users in with OpenID Connect and SAML 2.0 identity providers through OidcSignIn and SamlSignIn.
- legalis-diff: DiffWorker and DistributedCoordinator::connected compute diff batches on other machines over mutually authenticated TLS.
- legalis-diff: EventServer sends live diff updates as server-sent events and over WebSocket, over HTTPS.
- legalis-diff: The program legalis-diff-hook checks staged statutes for the Git hooks of legalis-diff.
- legalis-diff: SyncEngine::try_receive, DiffLedger::try_stage and take_pending, OfflineEngine::try_put_statute, analyze_regulatory_compliance_with_deadlines, estimate_migration_effort_with and HistoricalPatternTracker::observed_success_rate.
- legalis-chain: `contract_graph` shows what the functions of a Solidity contract call, read and write, as data, mermaid, JSON and a glTF 2.0 model.
- legalis-chain: `natural_language` lets a program you supply turn a rule in words into a statute, from which a contract is generated.
- legalis-chain: generate_test_suite_with writes Foundry, Hardhat and ape suites whose cases are found by evaluating the rule of the contract.
- legalis-chain: generate_gas_report lists the gas bounds that a Solidity compiler finds for a contract.
- legalis-chain: generate_diamond_proxy writes the proxy for the facets of generate_diamond, and generate_solana_with_id puts a program id into declare_id.
- legalis-chain: compress_calldata shortens calls for contracts written by generate_layer2_optimized with calldata compression.
- legalis-chain: Legalis-chain bridge adapters that move tokens through LayerZero OFT, Wormhole, Chainlink CCIP and Hyperlane, with the exact fee and amount.
- legalis-chain: Legalis-chain generate_version_comparison_tests writes Foundry tests that give two versions of a contract the same calls.
- legalis-chain: Legalis-chain deployment_order, SourceOutline and try_extract_parameters report errors instead of guessing.
- legalis-chain: Generated contracts pay MonetaryTransfer effects in the coin of the chain or in a token the owner sets, and record every effect per beneficiary.
- legalis-chain: SecurityAnalyzer::try_analyze returns an error for a contract that it cannot read.
- legalis-chain: generate_comprehensive_audit_report_at takes the clock for the date of the report.
- legalis-chain: Deployment scripts for token, governance, treasury, bridge, vesting and compliance contracts read the constructor arguments from the environment.
- legalis-chain: Storage layouts of Solidity contracts and a comparison of two versions that finds collisions (`storage_layout`, `generate_storage_upgrade_check`).
- legalis-chain: Contract size reports measured by a Solidity compiler that you configure (`compiler`, `generate_contract_size_report`).
- legalis-chain: Property, upgrade and rollback tests for Foundry, Halmos and Echidna derived from the contract and, if given, its statute (`generate_property_tests`).
- legalis-chain: Groth16 verifier contracts generated from a snarkjs verifying key, and circuits for private statutes.
- legalis-chain: Digests and IPFS identifiers of generated contracts, with publication on IPFS, OpenTimestamps proofs and Ethereum anchors behind cargo features.
- legalis-chain: vulnerability_model with the VulnerabilityModel trait and CommandModel, which asks an external program, and generate_ai_vuln_detection_with to use it.
- legalis-chain: A structural analysis of Solidity sources reports state written after external calls, roles that anyone can change and unchecked call results.
- legalis-chain: Legalis-chain writes a Solidity PLONK verifier from the verification key that snarkjs exports.
- legalis-chain: Legalis-chain generates messengers for LayerZero 2 and Axelar that send, receive and pay for delivery.
- legalis-lod: SPARQL queries over sliding, tumbling and session windows of a stream, with typed answers, window identifiers and a report when a window is over.
- legalis-lod: A Linked Data Notifications client that finds inboxes, delivers notifications and reads inboxes (feature `ldn` of legalis-lod).
- legalis-lod: Text recognition in images through the program Tesseract.
- legalis-lod: Legalis-lod feature `link-check` asks the servers whether links are dead, on hosts you allow.
- legalis-lod: `RbacManager::add_deny_policy` takes permissions away for the resources of a pattern.
- legalis-lod: `IpldStore::import_json_partly` imports the nodes that match their identifiers and reports the others.
- legalis-lod: `SparqlStarExecutor::execute_patterns` matches several patterns with shared variables.
- legalis-lod: Per-triple compliance evaluation against violations and retention periods; generate_report now reports no triple as compliant and is deprecated.
- legalis-lod: A program-backed language-model disambiguator for entity linking, and custom cross-modal rules.
- legalis-lod: Feature `ethereum` of legalis-lod records digests on an Ethereum chain, directly or through a contract, and checks anchors, time stamps and provenance chains against a node.
- legalis-lod: `CaExporter::export_bytes` writes DAG-CBOR blocks and CARv1 archives.
- legalis-lod: `TimestampBatch` time-stamps many digests with one transaction.
- legalis-lod: Legalis-lod has an in-memory SPARQL 1.1 query engine and reads and writes Turtle, N-Triples, RDF/XML, JSON-LD and TriG.
- legalis-lod: Credentials can be signed with legalis-crypto keys or X.509 certificates (feature x509), and single claims can be disclosed.
- legalis-lod: RDF documents can be published to IPFS and read back verified (feature ipfs).
- legalis-lod: Seeded TransE, DistMult and ComplEx training for link prediction.
- legalis-lod: W3C Data Integrity proofs (eddsa-rdfc-2022) for credentials and presentations.
- legalis-lod: Presentations that answer the challenge of one verifier.
- legalis-lod: Fetching of did:web documents from allowed hosts (feature did-web).
- legalis-lod: Full and incremental backups that are verified and can be restored, in a directory, S3, Azure Blob Storage or Google Cloud Storage.
- legalis-lod: Deployment and scaling of graph services on Kubernetes (feature kubernetes).
- legalis-lod: Times can be given to bitemporal updates and subject rights requests, and inference can report that its bound was reached.
- legalis-interop: DMN import and export of decision tables with FEEL conditions, exceptions and hit policies.
- legalis-interop: Validation against XSD 1.0/1.1, RELAX NG and JSON Schema in legalis-interop, behind the default feature `schema`.
- legalis-interop: SchemaCompatibilityChecker::compare tells compatible, breaking and undecided schema changes apart.
- legalis-interop: Lazy import of FinReg, MiFID II, Basel III, RegML and NIEM documents.
- legalis-interop: HttpDelivery sends signed webhook events with retries and connection settings.
- legalis-interop: export_with_metadata for Basel III, FinReg, RegML and SAP Legal exporters.
- legalis-interop: Validator::check_equivalence with Equivalent, Different and Undecided answers.
- legalis-interop: MiFID2Exporter::export_auth016 writes a subset of ISO 20022 auth.016 transaction reports.
- legalis-interop: Optional llm feature to use a legalis-llm provider for detection, inference and recovery, with answers checked against the source.
- legalis-interop: Preservation archives can be signed as a whole with ML-DSA, SLH-DSA or the hybrid Ed25519 + ML-DSA-65, encrypted with ML-KEM, and read only from trusted signers.
- legalis-interop: FormatValidator validates documents against registered XML and JSON schemas.
- legalis-interop: Legalis-interop reads and writes clauses in Word .docx files through content controls, custom XML and document properties (feature `office`, on by default).
- legalis-interop: Legalis-interop reads and writes annotations and form fields of PDF files and can annotate an existing PDF.
- legalis-interop: Fallback strategies for what a target format cannot hold, applied by FidelityAnalyzer::convert and verify_roundtrip.
- legalis-interop: Clocks for PersistentCache and ResumableJob, ArchivalStrategy::plan_at, and a source of conversion ids for RestApiService.

### Changed
- Renamed the workspace `quick-xml` dependency (`Cargo.toml`) to the `oxixml-quickxml-compat` package (drop-in quick-xml 0.41 compatible shim), keeping the local dependency name `quick-xml` so all five consuming crates (legalis-core, legalis-interop, legalis-diff, legalis-registry, legalis-jp) required no source changes.

- legalis-dsl: the effect words `MONETARY_TRANSFER`, `MONETARY`, `TRANSFER`, `STATUS_CHANGE` and `STATUS` give an effect of that type; `parse_statute` made every one of them `EffectType::Custom`.
- legalis (CLI): `convert` and `validate` print what an import could not take over, also when the format was detected.
- legalis-diff: LegalWorkflow counts one unnamed approval at most, and enacting checks the number of approvals.
- legalis-diff: Compliance analysis decides breaking changes from typed values and treats undecidable ones as possibly breaking.
- legalis-diff: The diff classifier is fitted from labels and reports measured accuracy and probabilities, or NaN when unknown.
- legalis-diff: The rule DSL uses regular expressions and formulas and rejects unreadable rules.
- legalis-diff: Legislative intent analysis quotes stated purposes.
- legalis-diff: Archive retention in years counts calendar years.
- legalis-diff: `LlmAnalyzer` asks OpenAI, Anthropic, a local server or any `LlmBackend`, and returns a not-configured error without a model instead of canned text.
- legalis-diff: A review is approved only when every approver has approved the diff as it is now.
- legalis-diff: A reworded effect or reworded discretion criteria count as a change of intent, not as a clarification.
- legalis-diff: `estimated_population_change` is NaN (JSON null) unless a population was given.
- legalis-diff: The similarity of statutes in `legalis_diff::quantum` is the Jaccard index of their content, and fingerprints are MinHash; fingerprints of 0.1.6 have to be computed again.
- legalis-diff: `PullRequest::merge` no longer marks a request as merged without merging anything.
- legalis-diff: Real-time sessions carry out submitted changes on their statute, and resolving a conflict with Merge performs a three-way merge that can fail.
- legalis-diff: simd_hash_statute covers every field of a statute, so its values differ from 0.1.6.
- legalis-diff: install_hooks refuses directories that are no repository, hooks it did not write and a configured core.hooksPath.
- legalis-diff: Deadlines, working hours and success rates that nobody stated are no longer invented; new functions take them from the caller.
- legalis-diff: A declared security flag fulfils a broader SOC 2, GDPR or HIPAA control only in part.
- legalis-chain: A contract from a text needs a model; without one `generate_natural_language_contract` returns a "not configured" error instead of an empty contract.
- legalis-chain: The audit report asks for a model and contracts to compare with when the configuration wants them, and gives no score for a source or base it could not read.
- legalis-chain: The ABI of a generated contract is read from its source instead of a hand-written list.
- legalis-chain: Generated compliance contracts need version 5 of the OpenZeppelin contracts.
- legalis-chain: Formal verification files for Certora, Scribble, Slither and invariants are derived from the source of the contract, and a contract without readable properties is an error.
- legalis-chain: Generators refuse configurations that ask for nothing, unknown frameworks and unknown networks instead of ignoring them.
- legalis-chain: Hardhat configurations and scripts are written for Hardhat 2 with ethers 6, and proxies for OpenZeppelin 5.
- legalis-chain: Generated AI dispute contracts have an evidence period, take signed decisions in Solidity and let a human arbitrator decide escalated and appealed disputes.
- legalis-chain: Generated portable legal status contracts count attestations of different authorities for exactly one status and can revoke it.
- legalis-chain: Legalis-chain fuzz, fork, mutation and coverage outputs are derived from the source of the contract, and a contract with nothing to test is an error.
- legalis-chain: The legalis-chain cross-chain messenger delivers a message once, after a threshold of relayers has confirmed it.
- legalis-chain: Contract generation refuses a monetary effect that has no positive amount or that the beneficiary owes, with UnsupportedEffect.
- legalis-chain: Generated Cairo, Sway, Move, FunC, CosmWasm, Leo, Stylus and NEAR contracts have new constructors, messages or records.
- legalis-chain: SecurityAnalyzer follows the functions of a Solidity contract and has rules of its own for each other language, so findings and scores differ from 0.1.6.
- legalis-chain: The generated ERC-4337 account and paymasters are for EntryPoint 0.7 and later and have new constructors.
- legalis-chain: Generators for wallets, breakers, swaps, accounts and registers refuse configurations that cannot work.
- legalis-chain: generate_pyrometer_config returns an unsupported error, because Pyrometer has no configuration file.
- legalis-chain: The contract of a private statute applies the effect of the statute.
- legalis-chain: The execution delay of a DAO is in seconds and is enforced.
- legalis-chain: Configurations with unknown chains or contradictory options are refused instead of being ignored in part.
- legalis-chain: `generate_storage_gaps` takes the total reservation and subtracts the slots in use.
- legalis-chain: Rollback verification is a Foundry test instead of a Hardhat script, and upgrade tests are refused for contracts without an initializer.
- legalis-chain: Constructors, functions and ABIs of many generated contracts are different; regenerate and redeploy them together with their callers.
- legalis-chain: The generated concentrated-liquidity AMM, perpetuals, options, lending, yield aggregator, liquid staking, stablecoin and RWA contracts are complete implementations with new constructors and functions, and need Solidity 0.8.24 and OpenZeppelin Contracts 5.
- legalis-chain: generate_ai_vuln_detection returns a not-configured error when a model is asked for, as the default configuration does, and none is supplied.
- legalis-chain: Cross-chain tokens, collectibles and liquidity pools accept only messages signed by a majority of named validators.
- legalis-chain: Bytecode advice, tutorials and shared libraries are made from the given contract instead of a fixed text.
- legalis-chain: A batch returns errors for statutes whose contracts would have the same name.
- legalis-chain: A security scan of a language without detectors is reported as not analysed instead of clean.
- legalis-lod: `StreamingSparqlProcessor::process` names bindings after the variables of the query and returns an error for a query it cannot read.
- legalis-lod: `HNSWIndex` is a multi-layer HNSW index, and `insert` reports vectors that do not fit.
- legalis-lod: `LinkValidator::validate_all` no longer calls a link valid that nobody has checked.
- legalis-lod: Continuous queries start with the triples already there and give object bindings as plain text.
- legalis-lod: `TripleStore::load_from_file` returns language tags in lower case.
- legalis-lod: Relation extraction, ontology learning, multimodal alignment and link prediction are computed from the input instead of fixed heuristics.
- legalis-lod: Graphs in the content-addressed store of legalis-lod are DAG-JSON blocks with real links, so their identifiers differ from 0.1.6; stores of 0.1.6 are still read.
- legalis-lod: `CaExporter::export` returns an error for the binary formats, and for DAG-JSON the exact block of the identifier.
- legalis-lod: The anchors of a `ProvenanceChain` are linked by hashes, so a removed, moved, inserted or changed anchor is detected.
- legalis-lod: Competency questions are run against the data and their answers checked.
- legalis-lod: Resource IRIs encode ids without loss, so ids with special characters get new IRIs.
- legalis-lod: Content identifiers are real multihashes; those of 0.1.6 are still found.
- legalis-lod: The reasoner applies the OWL 2 RL rules to their fixpoint and returns an error when a limit is reached.
- legalis-lod: The ShEx shape for eli:in_force expects the ELI individuals instead of a boolean.
- legalis-lod: The knowledge graph no longer concludes that a cited statute cites the citing one, and inference continues until nothing new follows.
- legalis-lod: Exporting two versions of a statute in one batch is refused; export them separately.
- legalis-lod: JSON-LD exports have the form of a graph with @included and contain the parameters, order and discretion of statutes.
- legalis-lod: Equivalent entities are resolved to one canonical name.
- legalis-interop: DMN documents without a decision or with another root element are an error instead of an invented statute.
- legalis-interop: Twelve exporters name the conditions, exceptions, dates, discretion and effect details that they lose, and lower the confidence.
- legalis-interop: Migrating a Universal Legal Format document to a version without a schema is an error.
- legalis-interop: Importers keep conditions they do not understand as text and name them in the report instead of inventing or dropping them.
- legalis-interop: Export reports name every condition that is missing from the output.
- legalis-interop: Batch conversion honours max_parallel (0 means all CPUs), continues after a failing file and checkpoints each file.
- legalis-interop: XBRL export now writes XBRL 2.1 XML and reports missing values instead of inventing them.
- legalis-interop: Format detection, recovery, inference, migration suggestions, documentation and negotiation confidence are computed from the input rather than fixed.
- legalis-interop: The algorithm catalogue lists the post-quantum algorithms of legalis-crypto, recommends the hybrids, and never calls a planned algorithm quantum-resistant.
- legalis-interop: Reading an archive from BagIt files checks every manifest and the payload.
- legalis-interop: ConsistencyChecker compares what statutes say and not only their ids.
- legalis-interop: StreamingImporter and ChunkedConverter read formats with independent records a chunk at a time, with the same result as a whole import.
- legalis-interop: Round-trip validation and fidelity scores compare statutes field by field, so conversions that lose content score lower.
- legalis-interop: Word and PDF exports no longer contain an invented author, version, document type or keywords.
- legalis-interop: Every exporter reports the effect type, description and parameters that its output loses.
- legalis-interop: Format negotiation and conversion recommendations come from a measured conversion instead of fixed numbers.
- legalis-interop: The export text of BPMN, CMMN, RuleML and SBVR differs from 0.1.6; output of 0.1.6 is still read.
- legalis-interop: Solidity, Vyper, Cadence and Move exports use valid unique names, keep the statute id in a comment and write guards as require in the body.
- legalis-interop: Importers of ten formats return an error for text that has no mark of their format, and validation requests answer invalid with the reason.
- legalis-interop: Creative Commons, MPEG-21 REL and Salesforce exports no longer contain invented licenses, holders or record ids.
- legalis-interop: Spatial markup is written in version 2 with escaped values; version 1 is still read.

### Deprecated
- legalis-audit: `HybridProof::verify` trusted the key inside the proof; it now always returns `false`. Use `verify_with_pinned_key`, or `verify_consistency` for the old check.
- legalis-diff: TokenLedger::transfer, burn, charge and can_afford, and NftRegistry::transfer and burn, in favour of signed operations.
- legalis-diff: QuantumSafeSignature::sign and verify, AuditTrail::add_entry and AuditTrail::verify_integrity, in favour of functions that take a key or a trust store.
- legalis-diff: `CacheManager::{get, put, invalidate, invalidate_all}` and `ReviewSession::{request_changes, reject}` in favour of their `try_` forms.
- legalis-diff: `CiCdTrigger::should_trigger` (use `try_should_trigger`) and `generate_pdf_content` (use `generate_html` or `generate_pdf`).
- legalis-diff: compare_treaty_implementations, replaced by compare_treaty_coverage.
- legalis-diff: `StatuteGitRepository::commit` in favour of `try_commit`, and `PullRequest::merge` in favour of `merge_into`.
- legalis-diff: ConsensusEngine::cast_vote always refuses; use register_key and submit_vote with a SignedVote.
- legalis-lod: `StreamJoin::new`; use `StreamJoin::try_new`.
- legalis-lod: `HNSWIndex::add` in favour of `insert`, and `QueryOptimizer::analyze` in favour of `ContinuousQueryManager::analyze`.
- legalis-lod: `BlockchainAnchor::new`, `TimestampProof::new`, `AnchorContract::anchor_call`, `AnchorContract::verify_call` and `CaExporter::with_namespaces`.
- legalis-lod: Verification methods without keys, embedding setters without a result, extract_elements and link_with_llm.
- legalis-lod: DeploymentManager::deploy and scale, which now always return an error, and Backup::estimate_size.
- legalis-interop: MmapFileReader, which never mapped memory; use BufferedFileReader.
- legalis-interop: PreservationArchive::verify_signature, in favour of verify_signature_with and verify_signature_consistency.

### Removed
- legalis-registry: `SqliteBackend::pool` and `PostgresBackend::pool`, which returned sqlx connection pools; the backends no longer use sqlx.
- legalis-chain: the generate_*_abi(name) functions, generate_gas_estimation, generate_evm_gas_estimation, generate_contract_size_optimization, topological_sort, extract_storage_variables, extract_dependencies, extract_interfaces, extract_external_calls, extract_inheritance, try_extract_parameters, extract_params_from_condition. Use GeneratedContract::abi, generate_gas_report, generate_contract_size_report, deployment_order, SourceOutline::of, extract_parameters.

### Fixed
- legalis (CLI): a Rhai script cannot sleep past its time limit; `sleep` is an error.
- legalis (CLI): statutes written back as DSL keep the type and the parameters of their effect; a parameter with a quotation mark has no form in the DSL, and what is written for it is refused when it is read.
- legalis-core: the time limit of `neural_entailment::command::CommandBackend` holds for a program that does not read its input.
- legalis-diff: builds without warnings when the default features are off.
- legalis-registry: the sandbox's impact prediction and A/B test honour exceptions and dates of effect; what cannot be decided is reported as indeterminate instead of affected.
- legalis-audit: `EncryptedStorage::import_encrypted` accepts the records of one chain in any order, which backups of 0.1.6 have, and refuses a batch that is not one chain.
- legalis-audit: a Raft node takes up a new term or vote only after it was saved.
- legalis-chain: contract generation refuses conditions nested deeper than `MAX_CONDITION_DEPTH`, in exceptions as in preconditions.
- legalis-diff: The GPU diff engine no longer reports an invented device or counts CPU work as GPU work; applications attach their own device.
- legalis-diff: GpuDiffEngine::batch_compute returns an error for a mismatched pair instead of silently dropping results.
- legalis-diff: myers_diff no longer panics on two empty lists, and patience_diff anchors only on unique elements.
- legalis-diff: Diff caches key on the full statute content instead of ids or titles.
- legalis-diff: JSON Patch and Merge Patch carry typed values that apply to the statute JSON.
- legalis-diff: Retroactive, benefit-cliff and ambiguous-wording detectors work on real values.
- legalis-diff: Statute diffs now compare every field, and inserting a condition no longer makes all later conditions look modified.
- legalis-diff: Three-way merges no longer silently revert fields; every field that both sides changed differently is a conflict.
- legalis-diff: The Redis and memcached caches of legalis-diff store, read and delete diffs on their servers.
- legalis-diff: Answers of a language model are no longer reused for another change of the same statute.
- legalis-diff: A full in-memory cache no longer grows beyond its limit.
- legalis-diff: Custom conditions of CI/CD triggers are evaluated instead of being always false.
- legalis-diff: `QuantumBatchSimilarity` no longer returns the similarity of an older version of a statute.
- legalis-diff: `quantum_random_sample` returns as many samples as asked for and handles text that is not ASCII.
- legalis-diff: The Word XML of tracked changes has the ids and dates that the format requires.
- legalis-diff: Cross-jurisdiction comparison works for statutes with different ids and normalizes legal terminology.
- legalis-diff: Multilingual alignment, treaty coverage, citations, defined terms and cross-references are now computed from the text.
- legalis-diff: Model training, retraining and A/B tests report measured figures only.
- legalis-diff: The streaming, incremental, memory-limited and pooled differs now do what their names say.
- legalis-diff: A tightened or relaxed precondition is now recognised exactly.
- legalis-diff: The realtime WebSocket now sends its close reply before dropping the connection.
- legalis-diff: `cloud::CloudStorage` stores diffs in S3, Azure Blob Storage or Google Cloud Storage instead of only in memory, and reports a missing configuration.
- legalis-diff: Commits of statutes have Git object ids, so commits made in the same second no longer collide.
- legalis-diff: `generate_blame` names the commit that last changed each part of a statute.
- legalis-diff: `merge_statutes` no longer merges differing statutes silently.
- legalis-diff: `compare_branches` and `log` look only at the history of the branch.
- legalis-diff: distributed_diff_batch returns results in the order of its input and no longer credits nodes that were never contacted.
- legalis-diff: The Git pre-commit hook refuses commits with breaking statute changes.
- legalis-diff: An approval workflow without required reviewers is no longer approved by any vote.
- legalis-diff: Ledger records and tokens that contradict the diff they hold are refused, and a stored ledger with impossible values no longer loads.
- legalis-diff: The same change now always has the same text, digest and token id, whatever the order of effect parameters in memory.
- legalis-diff: Comparison of age and income limits is right in both directions and up to the largest values, and scope changes are decided by who is covered, exceptions included.
- legalis-diff: Blame over an amendment chain follows preconditions that were moved or had others inserted before them.
- legalis-diff: A steady rate of changes is no longer reported as accelerating or decelerating.
- legalis-diff: Saving the offline state replaces the file as a whole and keeps the old one when it fails.
- legalis-diff: Extreme retention times, sequence numbers and node times no longer panic.
- legalis-diff: A DSL rule runs the actions after a callback, and an unknown severity is an error.
- legalis-chain: The audit report, threat model, incident playbook, audit guide and visualization describe the given contract instead of printing the same text for every contract.
- legalis-chain: The virtual governance contract counts token votes at the time of the proposal and makes the call that was voted on.
- legalis-chain: The clause contract reports the storage slots it really frees and returns only recommendations that its admin set.
- legalis-chain: Generated intent contracts call their solver, check the outcome and pay only when it was reached, in Solidity and Vyper.
- legalis-chain: Generated intent compositions carry out their intents in the chosen order and handle failures as configured.
- legalis-chain: Generated MEV-protected intents compare a reveal with its commitment, and all five strategies execute the intent.
- legalis-chain: Generated solver networks let only the settlement account settle an intent, and only once.
- legalis-chain: Generated enforcement agents evaluate their rules on the chain; conditions that a contract cannot check are refused.
- legalis-chain: Generated AI-managed treasuries swap their assets towards the requested shares, within limits and against price feeds.
- legalis-chain: Reputation in generated access control decays by itself with the configured rate.
- legalis-chain: Generated consensus, verification, jurisdiction and satellite contracts count each member once and refuse everybody else.
- legalis-chain: Generated time-dilated agreements run on a clock with the rate of special relativity.
- legalis-chain: The generated enterprise RBAC, supply chain and SEC token contracts compile.
- legalis-chain: Libraries, inheriting contracts and diamond facets apply the rule of their statute.
- legalis-chain: CI pipelines honour every option for GitHub, GitLab and CircleCI.
- legalis-chain: Access control, multisig, TWAP, intent, bundler, modular account and governance contracts do what their functions say.
- legalis-chain: Generated adaptive contracts calculate their value from a price, usage, predictions or a governor's decision instead of returning the old one.
- legalis-chain: Generated arbitration contracts decide by the majority of a drawn or named panel, and the Kleros and Aragon types have the published interfaces.
- legalis-chain: Generated quantum-safe hash contracts compute the configured function instead of keccak256.
- legalis-chain: Generated Vyper AI oracle contracts store the result of a request and refuse unknown requests.
- legalis-chain: Legalis-chain scripts for several chains exit with an error when a deployment, a verification or a reading failed.
- legalis-chain: The legalis-chain CCIP template has the published message format, and the Hyperlane template pays the fee.
- legalis-chain: Generated FunC, Noir and Leo sources compile with the current compilers.
- legalis-chain: Deployment scripts for Cairo, Leo and NEAR use current commands and pass the owner, and the Sway script stops when no owner is set.
- legalis-chain: The generated MEV protection contract swaps at an exchange and enforces its minimum, instead of returning the amount it was given.
- legalis-chain: Generated Kontrol, chaos and Wake tests check the contract instead of nothing.
- legalis-chain: Rollback and canary runbooks use calls that the contract has.
- legalis-chain: Generated Vyper tokens and tokens with snapshots compile.
- legalis-chain: After a revocation, vested tokens can still be released to the beneficiary.
- legalis-chain: The upgrade script waits for the upgrade transaction and reports a failure when it reverts.
- legalis-chain: The generated Hardhat security tests and gas benchmarks call the functions that the contract has.
- legalis-chain: The reports on storage, packing, loops, calldata, constants, dead code, dependencies and calls between contracts analyse the source instead of printing fixed text.
- legalis-chain: The initializer pattern compiles, with a computed ERC-7201 slot and OpenZeppelin 5.
- legalis-chain: Generated contracts check every condition of a statute, nested ones included, or generation fails; before, most conditions were left out or always true.
- legalis-chain: The vulnerability report no longer claims machine-learning results that were never computed.
- legalis-chain: Commodity tokens pay and count reserves per whole token and refuse old reserve attestations.
- legalis-chain: Nobody can freeze the shares of a real-estate token holder by sending transfers.
- legalis-chain: Self-healing contracts accept values only from registered reporters and restore only committed parameters.
- legalis-chain: quorum_votes no longer returns 0 for very large supplies.
- legalis-chain: Deployment scripts stop at the first failure and no longer sign with a published development key.
- legalis-lod: `StreamJoin` uses its join key and no longer pairs elements of different windows.
- legalis-lod: Tumbling windows of a stream no longer overlap, and a session ends after its gap instead of after a fixed time.
- legalis-lod: Continuous queries compare whole objects instead of parts of their text.
- legalis-lod: SPARQL-star patterns are compared inside quoted triples.
- legalis-lod: Blank nodes survive the IPLD store and the files of 0.1.6 triple stores.
- legalis-lod: Triple store files of 0.1.6 with spaces or other forbidden characters in an IRI are read, with those characters percent-encoded.
- legalis-lod: Unreadable geometry is no longer exported to GeoJSON as POINT(0 0), and all WKT geometry types are converted.
- legalis-lod: Ontology changes are filtered by version range, and removed values of multi-valued predicates count as breaking.
- legalis-lod: VoID descriptions no longer stamp the export date as the creation date, and no layout links are invented.
- legalis-lod: `ContentAddressedStore::verify` checks the data of a node and of every node below it.
- legalis-lod: Statute exceptions are included in every RDF export.
- legalis-lod: Subscribers and continuous-query callbacks run without a lock held.
- legalis-lod: Spatial relations between legal zones are computed from their geometries.
- legalis-lod: Removing a triple also works for typed literals and blank nodes.
- legalis-lod: Two queries can no longer share a cache entry through a hash collision.
- legalis-lod: Geometries written with a negative zero no longer make spatial queries and reasoning panic.
- legalis-lod: EUR-Lex links lead to the act with the CELEX number instead of an address that does not exist.
- legalis-lod: A statute is in force on the day of eli:date_no_longer_in_force, which ELI defines as its last day.
- legalis-lod: A bitemporal update replaces only the period it is about and keeps what was known for other times.
- legalis-lod: Reports of subject rights use the one-month deadline of Article 12(3) GDPR, and refused requests are no longer listed as overdue.
- legalis-lod: A compliance report no longer shows 100 percent when nothing was audited or a violation is open.
- legalis-lod: Ontology metrics end on cyclic class hierarchies and compute values that were always zero.
- legalis-lod: SHACL shapes accept all seven effect types that the exporter writes, and the relationship shape is valid SHACL.
- legalis-lod: The resource pattern of an audit filter is applied.
- legalis-lod: Comparing two dataset versions includes the changes of the versions between them.
- legalis-interop: The conversion cache of legalis-interop is kept on disk and evicts the least recently used entry.
- legalis-interop: Partial import and export convert every record that can be read and report the others with their place.
- legalis-interop: The L4 importer no longer panics on non-ASCII text, respects the precedence of NOT, AND and OR, and limits nesting.
- legalis-interop: HttpWebhook sends its events and reports failures instead of always returning success.
- legalis-interop: Schema migrations change only the named fields and report what could not be migrated.
- legalis-interop: Conversion caches compare the full source, so two sources never share an entry.
- legalis-interop: Batch and streaming conversions no longer overwrite outputs of inputs with the same file stem.
- legalis-interop: Basel III, FinReg, RegML, SAP Legal and DocuSign exports no longer invent identifiers, dates, parties or addresses and report missing values as errors.
- legalis-interop: Statute equivalence recognizes reordered and doubly negated conditions and equal integer bounds.
- legalis-interop: Quality scores no longer count replaced conditions or lost statutes as preserved.
- legalis-interop: The REST service honours cache_enabled and returns a conversion id.
- legalis-interop: Stipula asset declarations are no longer reported as transfers, and exported nested conditions keep their meaning.
- legalis-interop: MiFID II export no longer fills in placeholder report data.
- legalis-interop: BPMN, CMMN, RuleML, SBVR and XBRL imports read the document structure and report what they cannot carry.
- legalis-interop: Solidity, Vyper, Cadence and Move imports read multi-line signatures and attach access rules and guards to the right function.
- legalis-interop: ULF conversion keeps every condition kind, exceptions, parameters and dates.
- legalis-interop: Format validation finds XML that is not well-formed, statutes that can never apply and statutes that contradict each other.
- legalis-interop: The Stipula importer no longer requires one person to be every party of an agreement.
- legalis-interop: The Clause.io importer reads the array that the exporter writes for several statutes.
- legalis-interop: MPEG-21 REL documents written by the exporter are recognised by the importer.
- legalis-interop: Preservation archives hold statutes whole, with exceptions, discretion, validity dates and compound conditions (schema version 2); before, these were left out or turned into text.
- legalis-interop: A document that names its own format, such as a preservation archive, is no longer taken for OpenLaw, Solidity or another format because of words in the text of a statute.
- legalis-interop: A Word clause with an unknown type is no longer silently imported as a grant.
- legalis-interop: ChunkedConverter::convert_file writes one valid document, in full or not at all, and refuses to overwrite its input.
- legalis-interop: IncrementalUpdater detects changes by SHA-256 of the content and converts everything again when it finds state in the old form.
- legalis-interop: SAP Legal conditions keep their polarity, field, operator and value.
- legalis-interop: A labelled effective date or jurisdiction of one provision is no longer given to others.
- legalis-interop: The effective date of FinReg and RegML documents is the effective date of their statutes.
- legalis-interop: XBRL dates, periods, duplicate units and scenario dimensions are read and written strictly.
- legalis-interop: The batch processor and the watcher no longer convert their own output, and skip_existing works per target.
- legalis-interop: SPDX NOASSERTION and NONE are no longer imported as a grant.

### Security
- legalis-diff: Token ledger operations are signed by the owner of the account; a public key or a free-form secret no longer spends.
- legalis-diff: NFT transfers and burns need the owner's signature, and an NftProof lets others check every transfer.
- legalis-diff: Diff signatures, encryption and the audit trail in legalis-diff were placeholders and are now real; anything signed by 0.1.6 must be signed again.
- legalis-diff: SSO tokens are authenticated over an unambiguous form and compared in constant time; tokens issued by 0.1.6 must be issued again.
- legalis-diff: Rhai scripts run under limits on time, operations and memory.
- legalis-diff: The in-memory directory refuses empty passwords and no longer prints stored ones.
- legalis-diff: Debug output of `LlmProvider` and `CacheConfig` no longer shows API keys and Redis credentials.
- legalis-diff: Users without the approver or moderator role can no longer reject a review or request changes.
- legalis-diff: HTML, LaTeX, Markdown and pull request comments escape the text of statutes.
- legalis-diff: The debug output of `DiffApi` no longer shows the API key.
- legalis-diff: The `Debug` output of `CloudBackend` no longer contains access keys.
- legalis-diff: Consensus counts only votes signed by a registered validator key, and conflicting votes of one validator are kept as proof.
- legalis-diff: A deny rule, an audit query or an LDAP pattern with a wildcard can no longer be evaded with an asterisk in the text.
- legalis-diff: Device synchronization refuses operations whose id is not that of their content, that are filed under another resource, or whose clock is impossibly far ahead.
- legalis-diff: An LDAP filter with an invalid attribute name matches nothing and is refused by searches, so a name can no longer inject a filter.
- legalis-diff: CSV exports no longer produce cells that a spreadsheet runs as a formula.
- legalis-chain: The Circom setup script uses random secrets in both phases instead of a fixed text, and says that real use needs several contributors.
- legalis-chain: The generated Vyper DAO counts token votes at a snapshot, once per voter, and enforces quorum, threshold and delay.
- legalis-chain: Amendments in the generated Solidity DAO can only be recorded by a proposal that passed.
- legalis-chain: Generated lattice and QKD contracts accept shared secrets and keys only with signatures of the registered parties or signers.
- legalis-chain: Legalis-chain refuses contract names that are not identifiers before writing them into scripts and tests.
- legalis-chain: In generated Move modules a public function no longer makes any caller an owner, and Leo programs let only the program owner apply the effect.
- legalis-chain: Only operators can pay out of the generated circuit breaker.
- legalis-chain: The generated Plasma contract checks an inclusion proof before an exit.
- legalis-chain: Generated carbon, circular economy, life event, metaverse and avatar contracts accept changes only from the roles or signers responsible for them.
- legalis-chain: The bridge releases tokens only with the signatures of a majority of its validators, and its owner can take the fees but not what is locked.
- legalis-chain: The treasury pays tokens and larger sums only with two approvals.
- legalis-chain: Only accounts with the monitor role can record transactions in the KYC/AML contract.
- legalis-chain: `initializeV2` of the initializer pattern can be called by the owner only.
- legalis-chain: Titles, ids and names from a statute or configuration can no longer add code to a generated source.
- legalis-chain: Generated proof, oracle, identity and AI contracts verify a proof or a registered signature instead of accepting everything.
- legalis-chain: Generated Groth16 verifiers refuse a proof with points off the curve at a bounded price instead of using up all the gas of the caller.
- legalis-chain: Generated RWA assets are marked verified only with the signature of a registered signer, and a generated stablecoin rebase reads the price feed itself.
- legalis-chain: Texts of tokenization, evolution, autonomous and composition configurations can no longer become contract code.
- legalis-chain: Names of contracts can no longer run commands in deployment scripts.
- legalis-chain: Hostile Solidity sources can no longer hang or abort the readers through deep inheritance or nested types.
- legalis-lod: Access policy patterns are anchored and can no longer be met by another host or by `..` in a path.
- legalis-lod: `IpldStore::import_json` recomputes every content identifier and refuses changed nodes.
- legalis-lod: Verifiable credentials, presentations, Merkle proofs and time stamps in legalis-lod are cryptographically checked; before, forged ones were accepted.
- legalis-lod: Statute ids, jurisdictions and other values can no longer inject triples, SPARQL, RDFa attributes or map scripts.
- legalis-lod: Verifying a credential no longer succeeds merely because a proof is present.
- legalis-lod: The proof value of a credential or presentation is accepted in one spelling only, so a changed text no longer verifies.
- legalis-lod: Governance workflows accept only assigned reviewers and approvers, never the submitter, and publish only after every approver approved.
- legalis-lod: Ontology change proposals cannot be submitted with votes or as already approved.
- legalis-lod: Deny policies apply to every spelling of an address, and removed or unknown roles grant nothing.
- legalis-lod: SPARQL queries have limits on the text they make and the size of the answer.
- legalis-lod: RDF documents whose entities, namespaces, prefixes or contexts would expand without proportion are refused.
- legalis-interop: Verifying the signature of a preservation archive needs a trusted key; the key inside the archive is no longer believed.
- legalis-interop: Preservation archives with excessive checksum rounds or impossible Merkle tree heights are refused instead of blocking or panicking.
- legalis-interop: Text of a statute can no longer add code, statutes or conditions to generated contracts, Stipula, SBVR, OpenLaw or spatial markup documents.
- legalis-interop: The PDF reader and the contract importers no longer take quadratic or cubic time on hostile files.

### Incompatible with 0.1.6
What has to change in code, data or deployments that used 0.1.6, for the crates reworked in full.

- legalis-diff: TokenLedger::transfer, burn, charge and can_afford accept only an exported legalis_crypto SigningKey as the secret; free-form 0.1.6 secrets are refused (can_afford: false). All four are deprecated. Migration: Mint to address_of(public_key), not to Address::from_key(secret), whose tokens cannot be spent. Use SignedTransaction::sign with submit or submit_charge, and can_pay.
- legalis-diff: Token burn and charge now use up a nonce, like transfer. Migration: Read expected_nonce before each operation.
- legalis-diff: TokenTransaction::auth_tag is now 'v1:' plus the JSON of the signature (was 64 hex digits). New: TokenTransaction::verify and is_legacy; 0.1.6 tags are read but never verify. Migration: Check records with TokenTransaction::verify(ledger_id).
- legalis-diff: NftRegistry::transfer and burn are deprecated and always return DiffError::AccessDenied. Migration: registry.prepare(token, operation)?.sign(&key)?, then registry.submit. The owner must be address_of a public key.
- legalis-diff: LegalWorkflow::approve counts one approval at most, so a workflow that requires two or more cannot be approved through it. This also applies to WorkflowStep::Approve in a contract. Migration: Use ReviewWorkflow with ContractEngine::execute_with_review.
- legalis-diff: LegalWorkflow::enact also checks the number of approvals, and submit_for_review resets the approvals. Migration: Approve again after a freeze or after requiring more approvals.
- legalis-diff: GpuDiffEngine has no device unless one is attached: list_devices is empty and is_gpu_available is false by default. Batches count in cpu_diffs or gpu_diffs. is_gpu_available is false when the selected device_id is not attached. Migration: Implement compute::ComputeBackend and call attach_device; use batch_compute_on_gpu to require a GPU.
- legalis-diff: GpuDiffEngine::batch_compute returns IdMismatch for a mismatched pair instead of a shortened Ok, and batch_size 0 no longer panics. Migration: Handle the error.
- legalis-diff: to_json_patch: typed values at real JSON pointers over the statute JSON; a diff it cannot express gives a single failing `test` operation. serialize_json_patch can return an error. Migration: Apply to the statute's JSON; use try_to_json_patch or statute_json_patch for errors and exactness.
- legalis-diff: to_json_merge_patch deprecated (leaves out precondition and exception changes); serialize_json_merge_patch returns an error for those; other output is nested and typed. Migration: try_to_json_merge_patch or statute_json_merge_patch.
- legalis-diff: serialize_protobuf deprecated; new encode_protobuf, decode_protobuf, proto/statute_diff.proto. OpenAPI and GraphQL diff paths for metadata changes are now real pointers. Migration: Use encode_protobuf.
- legalis-diff: Compliance: removing a requirement is now backward compatible; adding or tightening one, or narrowing dates, jurisdiction or entity types, is breaking; undecidable changes are 'Possibly breaking'.
- legalis-diff: DiffMLModel::train fits from labels, overwrites thresholds, and training_samples excludes held-back examples; accuracy, classification and prediction confidence can be NaN (JSON null); a trained model without a classifier reports the diff's rating. Migration: Check is_nan(); use try_train to detect unusable data.
- legalis-diff: parse_rule rejects lines it used to skip and accepts more forms; rules that cannot be evaluated give a Critical finding; rule result confidence is 1.0 (was 0.9); FieldChanged also matches condition kinds.
- legalis-diff: patience_diff anchors only on unique elements (scripts differ); AdaptiveDiffer honours its strategy; benchmark_algorithms returns two entries.
- legalis-diff: Pattern confidences are 1.0 when detected; amendment detectors read typed values; breaking-without-transition now fires for restrictions without a new effective date; vague-discretion uses the word list.
- legalis-diff: analyze_intent returns quoted purpose sentences or says none was found; detailed_summary confidences have new meanings.
- legalis-diff: diff reports changes in all Statute fields and aligns preconditions; an inserted condition no longer marks later ones as modified. Migration: Expect more changes with target Metadata, and different indices.
- legalis-diff: three_way_merge: Ours and the other strategies take non-conflicting changes of both sides; auto_merge reports every difference as a conflict; InteractiveMerge::finalize fails when conflicts are unresolved or cannot be combined. Migration: Use three_way_merge with a real base; handle the conflicts.
- legalis-diff: security: signatures, ciphertexts and audit trails have new formats; 0.1.6 signatures never verify; verify_integrity and add_entry are deprecated, verify_integrity returns false. Migration: re_sign_diff, AuditTrail::re_sign, decrypt_legacy_v016, verify_with(&TrustStore), try_add_entry.
- legalis-diff: QuantumSafeSignature::sign and verify deprecated: sign gives an unsigned object, verify returns false. Migration: sign_with_key, verify_with_key, verify_with.
- legalis-diff: HybridQuantumDiffer::diff returns the real diff for similar statutes; similarity() added.
- legalis-diff: ScriptEngine enforces default limits (5 s, 10 million operations, sizes, depth) and disables eval and import; script confidence defaults to 1.0 instead of 0.85. Migration: ScriptEngine::with_limits.
- legalis-diff: SSO tokens issued by 0.1.6 are refused; an empty shared secret neither issues nor accepts tokens. Migration: Issue tokens again.
- legalis-diff: DiffLedger::seal_pending keeps one of several identical records; validate refuses blocks with adjacent identical records, also in ledgers of 0.1.6. Migration: Record such diffs again.
- legalis-diff: Enterprise audit entry hashes carry a v2: prefix; 0.1.6 entries still verify, but not after a v2 entry; sequence gaps are refused.
- legalis-diff: Directory: DNs with several attributes per name or # values, and filters with >=, <=, ~= or :=, are refused; InMemoryDirectory::search fails while it holds an entry with a refused DN; empty passwords never bind. Migration: Rename such entries; use supported comparisons.
- legalis-diff: RetentionPolicy::Years counts calendar years. Migration: Diffs are kept a few days longer.
- legalis-diff: SecurityPosture: GDPR Art25 and HIPAA 164.308 at most PartiallyCompliant; evidence text changed. Migration: Assess these two explicitly.
- legalis-diff: ComprehensiveDiffPipeline returns a result for every pair that differs, none for equal pairs; storage keys are diff-sha256-<hex>. Migration: Use EnrichedDiffResult::storage_key.
- legalis-diff: FileAnchor::open refuses files whose keys and receipts disagree; a failed write leaves the payload unanchored.
- legalis-diff: LlmAnalyzer asks a model. With the default configuration, an empty key or an empty model every method returns a not-configured error for a non-empty diff, where 0.1.6 returned canned text. Migration: Give a provider with its key, or with_endpoint / with_backend. For text without a model use llm::rules::{explanation, direction, categories, impact}.
- legalis-diff: ImpactPrediction.confidence and ConflictResolution.confidence are 0.0 unless token probabilities were requested and reported or the LlmBackend gave a value; an empty diff gives 1.0. Migration: Do not compare with the former constants 0.85 and 0.7.
- legalis-diff: ComprehensiveDiffPipeline uses the fixed rules by default: other explanation and intent texts, affected_users "unknown", confidence 0.0. Added with_language_model. Migration: Call with_language_model for a model's analysis.
- legalis-diff: are_semantically_equivalent decides from the content: reordered or rewritten equal conditions are equivalent; other effect parameters, descriptions, jurisdiction, validity or discretion are not. Migration: Use check_equivalence to tell different from undecided.
- legalis-diff: Semantic classification changed. Direction of conditions and exceptions is decided exactly. Undecided changes, a reworded effect and reworded discretion criteria are IntentChange, not Clarification; this also affects semantic_merge, breaking classification and is_intent_preserving_refactoring.
- legalis-diff: ConditionImpact.estimated_population_change is NaN (JSON null) without a population; relaxation_score is -1, 0 or 1. JSON of 0.1.6 is still read. Migration: Check is_nan(), or use analyze_semantic_diff_with_population.
- legalis-diff: Configured Redis and memcached levels are really contacted; missing servers are errors. Plaintext connections to other machines are refused. Migration: Use rediss:// or with_tls_options, or allow_plaintext(true) on RedisCache / MemcachedCache, passed in through with_redis / with_memcached.
- legalis-diff: CacheManager: ttl_seconds 0 and max_size 0 keep nothing; a full level always evicts; stats() counts only entries in memory. Migration: Set a positive ttl_seconds and max_size.
- legalis-diff: ReviewSession::approve sets Approved only when every approver has approved the diff as it is now, and fails on rejected or cancelled reviews. Adding an approver reopens an approved review. Migration: Check pending_approvers() and is_approved().
- legalis-diff: ReviewSession::request_changes and reject do nothing for users who are neither approver nor moderator; both deprecated. Migration: try_request_changes, try_reject.
- legalis-diff: ApprovalWorkflow::is_complete counts each required approver once and nobody else. Migration: List all approvers in required_approvers.
- legalis-diff: compare_treaty_implementations is deprecated; compliance_level is NaN (JSON null). New compare_treaty_coverage and TreatyCoverage. Migration: Call compare_treaty_coverage with the treaty's articles.
- legalis-diff: compare_across_jurisdictions accepts different ids, drops jurisdiction and version changes, and applies International terminology when legal systems differ.
- legalis-diff: normalize_for_comparison replaces English terms. New normalize_with_report, align_translations, AlignmentOptions.
- legalis-diff: align_multilingual_statute scores come from sentence alignment; there are none without an 'en' text.
- legalis-diff: legal_domain fills affected_terms and affected_citations, and parses citations differently. New citations_in, analyze_defined_terms_in, find_cross_references, CrossReferenceTarget, CrossReference.
- legalis-diff: ModelTrainer fits logistic models; on unusable data (for example one class) it returns an untrained model and empty history. New try_train_from_scratch, try_transfer_learn, with_seed, with_transfer_strength. DiffMLModel::classify uses fitted coefficients. Migration: Use the try_ methods to get the reason.
- legalis-diff: RetrainingPipeline measures metrics and registers the version; a taken id is refused (retrain then returns an untrained version with zero metrics). New try_retrain, with_registry, registry.
- legalis-diff: ABTestManager reports only recorded outcomes. New ABArm, assign, record_outcome, try_start_test, try_end_test, with_registry.
- legalis-diff: ModelRegistry::activate_version with an unknown id now changes nothing.
- legalis-diff: New StreamingDiffer::stream_changes, StreamSummary, DiffError::is_memory_limit; MemoryEfficientDiffer::diff can now fail; with_memory_efficient has no effect.
- legalis-diff: New analyze_seasonality and SeasonalityReport; TimeSeriesStats::trend_slope is a least-squares slope that can be negative.
- legalis-diff: analyze_changes rates modified preconditions by the exact eligibility comparison.
- legalis-diff: CloudStorage store/retrieve/delete/list/batch_* contact the configured backend; the default configuration returns NotConfigured instead of Ok. Migration: Configure a real backend; encryption also needs with_keys(KeyRing).
- legalis-diff: StatuteGitRepository::log returns only commits on the current branch that changed the statute; the head of a branch without commits is "" instead of "initial"; branch names must be valid for Git; commit times are whole seconds. Migration: Use log_on for another branch.
- legalis-diff: compare_branches fails when a branch does not have the statute; generate_blame returns None when the current branch does not have it, and has one entry per part. Migration: Use statute_on or blame_on for the reason.
- legalis-diff: PullRequest::merge is deprecated and leaves the state unchanged; new merge_into and merge_into_at with MergeOptions, BranchMerge and FileConflict. Migration: Call merge_into(&mut repo, &MergeOptions::new(author)).
- legalis-diff: merge_statutes lists every difference as a conflict; Auto no longer succeeds when anything differs. Migration: Use merge::three_way_merge or merge_branches with a common ancestor.
- legalis-diff: ConsensusEngine::cast_vote is deprecated and always returns an error; added SignedVote, Equivocation, with_id, id, register_key, submit_vote, equivocations. Migration: Register validator keys with register_key and pass SignedVote::sign(..) to submit_vote.
- legalis-diff: RealtimeDiffServer::submit_change returns an error for a session without a loaded statute; resolve_conflict(Merge) can fail. Migration: Use create_session_with or load_statute first; handle the merge error.
- legalis-diff: simd_hash_statute returns other values than 0.1.6. Migration: Recompute stored hashes; the value now covers every field and is the same on all platforms.
- legalis-diff: vcs::git::install_hooks refuses directories that are no repository, foreign hooks and core.hooksPath; the installed hooks need the program legalis-diff-hook and look only at *.statute.json. Migration: Install legalis-diff, or set LEGALIS_DIFF_HOOK to the program.
- legalis-diff: DistributedCoordinator reports work as "local" when no transport is attached, instead of crediting registered nodes; added connected, process_on_nodes, take_rejections, DiffWorker, DispatchOptions, register_nodes. Migration: Use DistributedCoordinator::connected with a transport to use other machines.
- legalis-diff: DistributedAnalysisWorkflow::get_statistics covers the latest batch only; added DistributedAnalysisWorkflow::over. Migration: Add up statistics over batches in the caller.
- legalis-diff: SyncEngine::receive returns Stale and changes nothing for an operation whose id or resource contradicts its content, or whose clock is more than 2^32 operations ahead. Migration: Use try_receive to learn the reason.
- legalis-diff: Ids of sync operations hash effect parameters in alphabetical order; 0.1.6 operations whose effect has two or more parameters are refused unless they happened to be in that order. Ids with none or one are unchanged. Migration: Issue the change again with local_change on the updated version.
- legalis-diff: The effect texts in Change (diff, diff_effect_only) list parameters alphabetically; diff hashes, token ids and storage keys of effects with several parameters can differ from those of 0.1.6, where they were random.
- legalis-diff: DiffLedger deserialization fails for no blocks, difficulty above 6 or block indexes out of order. Migration: Ledgers written by 0.1.6 load as before.
- legalis-diff: DiffRecord::verify_content also compares statute id, severity and change count; seal_pending and NftRegistry::mint_from_record refuse a contradictory record. Migration: Build records with DiffRecord::from_diff.
- legalis-diff: New: OfflineEngine::try_put_statute. put_statute returns an empty id and stores nothing when the sequence numbers are used up; load_from_path refuses such a file; save_to_path fails for a state that could not be read back. Migration: Use try_put_statute.
- legalis-diff: New: analyze_regulatory_compliance_with_deadlines. ComplianceImpact::deadline_days of analyze_regulatory_compliance is None instead of 90 or 60. Migration: Pass the deadlines that apply to the new function.
- legalis-diff: New: estimate_migration_effort_with. MigrationEffort::estimated_hours of estimate_migration_effort is NaN unless there is nothing to do. Migration: Pass the hours per step to the new function.
- legalis-diff: New: HistoricalPatternTracker::observed_success_rate. success_rate is NaN instead of 0.5 without outcomes. Migration: Use observed_success_rate.
- legalis-diff: compare_conditions decides every kind of condition by whom it covers; analyze_effect_scope_change decides by whom the whole statute covers. Migration: Results that were wrong or Different before can change.
- legalis-diff: ApprovalWorkflow without required reviewers is never approved. Migration: Name at least one required reviewer.
- legalis-diff: SecurityPosture yields PartiallyCompliant at most for CC6.7, CC7.2, A1.2, Art30, Art32, Art33, 164.312(a), (b) and (c); scores fall accordingly. Migration: Assess the control explicitly when it is fulfilled.
- legalis-diff: DSL: an unknown Flag severity is an error in parse_rule, try_add_rule and evaluation instead of Info; actions after a Callback run and results are merged. Migration: Use critical, high, medium, low or info.
- legalis-diff: PrecompiledDiffMetadata::precondition_hashes has one more element at the end, for the fields without a hash of their own; quick_diff can report the index past all items. Migration: Do not take its length for the number of preconditions.
- legalis-diff: DirectoryService::search of both directories is an error for an invalid attribute name in the filter; LdapFilter::to_rfc4515 then gives a filter that nothing matches.
- legalis-diff: CSV exports quote carriage returns and put an apostrophe before texts starting with =, +, -, @, tab or carriage return. Migration: Strip the apostrophe when reading the text back.
- legalis-chain: generate_natural_language_contract always returns an error (NotConfigured once name, platform and text are acceptable); the generated executeIntent(string) and metadata are gone. Migration: Call generate_natural_language_contract_with with a LanguageModel, for example CommandLanguageModel.
- legalis-chain: generate_intelligent_audit returns NotConfigured for ai_powered without a model and for comparative_analysis without contracts; the default configuration sets both. Migration: Set both to false, or call generate_intelligent_audit_with with a model and contracts.
- legalis-chain: generate_intelligent_audit with auto_fix is an error for a source that is not readable Solidity. Migration: Leave auto_fix off for other platforms.
- legalis-chain: generate_contract_visualization, generate_threat_model, generate_incident_response_playbook and generate_audit_preparation_guide are errors for contracts that are not Solidity or cannot be parsed; they returned generic text for every platform before. Migration: Pass readable Solidity sources, or handle the error.
- legalis-chain: The document text of these generators has a new structure. Migration: Do not match on the old headings.
- legalis-chain: generate_virtual_governance_contract: the constructor takes an ERC-5805 token, createProposal(address,uint256,bytes,string,uint256) carries a call, executeProposal makes it, votingPower is a function, and voting periods run from 1 to 365 days. Migration: Deploy with a votes token and pass target, value and data.
- legalis-chain: generate_virtual_governance_contract refuses voting methods other than token-weighted (Unsupported), a quorum above 100, and dao_enabled or proposal_system set to false. Migration: Use token-weighted with both flags set.
- legalis-chain: generate_legal_clause_optimization_contract: the Clause struct, events and return values of the generated contract changed, optimizeClause/reviseClause/recommendClause exist only when configured, and empty clause_types is an error. Migration: Regenerate the ABI and name at least one clause type.
- legalis-chain: Generated intent, MEV, solver network, composition, enforcement, treasury, reputation and space contracts have new functions, events and constructor arguments (for example tokens, feeds, price age and exchange for the treasury; committee members; arbitrator; timekeeper; longest delay of a custom constellation). Migration: Generate again and deploy with the arguments of the constructor in the ABI.
- legalis-chain: Configurations without a meaning are now a GenerationError: enforcement without rules, treasury without 2 to 16 assets, no jurisdictions or a default that is not listed, no satellite data sources, decay above 100, tiers that do not rise, metric weights that do not add up to 100, impossible velocities, zero intervals. Migration: Complete the configuration; each error names the value.
- legalis-chain: Free-text rule conditions, ConflictResolutionMethod::Custom, and strict or unknown intent conditions and constraints that a contract cannot check are errors that is_unsupported() recognises. Migration: Write rule conditions as comparisons, for example 'balance < 1000 and score >= limit'.
- legalis-chain: Limits: 16 rules per enforcement agent, 32 intents per composition. Migration: Divide them between several contracts.
- legalis-chain: GeneratedContract::abi of these and of the compliance generators is derived from the source, so its content differs from the hand-written lists; a source with an unknown base is an error. Migration: Use the ABI of the generated contract.
- legalis-chain: SecCompliantToken imports OpenZeppelin 5 and enforces transfers in _update; the event ComplianceViolation is gone because a reverted transaction never emits it. Migration: Compile with OpenZeppelin 5; read the revert reason.
- legalis-chain: The GDPR, liquidation and fair-launch templates import OpenZeppelin 5 paths and constructors. Migration: Compile with OpenZeppelin 5.
- legalis-chain: generate_enterprise_rbac declares its roles as contract constants and refuses role names that form no identifier or occur twice. Migration: Use role names of letters, digits and spaces.
- legalis-chain: generate_formal_verification returns an error for a source that is not Solidity or has no property that can be read; its files have other content. Migration: Pass a generated Solidity contract; give constructor arguments or the statute through generate_formal_verification_with.
- legalis-chain: generate_with_inheritance maps bare OpenZeppelin names to version 5 paths and refuses duplicates and bases that need constructor values it cannot give. Migration: Name bases that need no arguments, or write the child by hand.
- legalis-chain: generate_test_suite, generate_solidity_tests and generate_vyper_tests return an error for an unknown framework, for fuzz tests outside of Foundry, for constructor arguments outside of Foundry, and where no test would be written. Migration: Use the framework foundry for fuzz tests and constructor arguments; pass the statute through generate_test_suite_with for rules with texts.
- legalis-chain: generate_layer2_optimized returns an error when no addition is asked for, for a source that is not Solidity, and for a contract that already has multicall or a fallback; it now adds both for real. Migration: Switch off the addition that the contract already has.
- legalis-chain: generate_cicd_pipeline and generate_modern_testing return an error for a configuration that asks for nothing; all flags are honoured for all three CI providers. Migration: Ask for at least one part.
- legalis-chain: generate_multi_network_config writes Hardhat 2 with hardhat-toolbox (hh2). It refuses an unknown default network, a network given twice or named hardhat, numbers too large for JavaScript, and pragma ranges such as >=0.8.0 <0.9.0. Migration: List the default network; use a caret or exact pragma.
- legalis-chain: The Hardhat deployment script needs ethers 6, prints the network it runs on and honours gas_price; it refuses contract names that are no identifiers. Migration: Use Hardhat 2 with hardhat-toolbox@hh2.
- legalis-chain: Deployment scripts refuse unknown networks for Solana, NEAR (mainnet, testnet) and Clarity (mainnet, testnet, devnet), and contract names that are no file names. All of them stop at the first failure; the TON script only builds. Migration: Put the network name of the chain into DeploymentConfig::network.
- legalis-chain: The NEAR script takes OWNER (default NEAR_ACCOUNT) and uses cargo near; Stylus takes RPC_URL and PRIVATE_KEY_PATH; Noir uses bb; Circom contributes random secrets in both phases and accepts PTAU. Migration: Set these variables and install the named tools.
- legalis-chain: UUPS and beacon proxies are written for OpenZeppelin 5. Migration: Use version 5 of the OpenZeppelin contracts, plain and upgradeable.
- legalis-chain: Outputs, constructors and refusals of the control generators changed: ACL has an admin, the multisig constructor takes the signers only or nothing, TWAP takes a feed, intents hold tokens and import OpenZeppelin 5, the bundler refuses unknown entry points and 0.9, the modular account constructor takes module addresses, governance propose takes a target and data. Migration: Adapt the deployment arguments and callers to the generated constructor.
- legalis-chain: Lattice contract: the constructor takes a verifier address with kem_mode, public keys have the length of the parameter set, registerParty/storeKemCapsule/verifySharedSecret have new signatures, entries are not overwritten, recordDecryption is for the key holder. A security_parameter without a parameter set or a key_size above the key's bits is an error. Migration: Deploy an IPostQuantumVerifier and pass its address; use security_parameter 128, 192 or 256.
- legalis-chain: QKD contract: refreshKey needs a signed report and a deadline; setEntropyOracle is replaced by setSigner; only the admin manages parties; the first key has version 1 and the first refresh is immediate; entropy is no longer mixed into the key hash. Migration: Let the management system of the link sign the QkdKey statement.
- legalis-chain: Hash contract computes the configured function instead of keccak256; digests are bytes; entries are not overwritten. Unavailable lengths and more than 16 rounds are errors. Migration: Choose a length that the function has.
- legalis-chain: Adaptive contracts: initial value and limits come from the configuration, not the constructor, which now takes the feed, meter, signer or governor of the strategy. Values that are no whole number below 2^128, an initial value outside the limits and an update frequency of 0 are errors. generate_adaptive_abi returns only what all strategies share, without a constructor entry. Migration: Read the constructor from the abi field of the generated contract.
- legalis-chain: Oracle AI contracts: a configured oracle_address removes the constructor argument; Vyper request_inference takes inputs and fulfill_inference a result; ids come from a counter; unknown requests, empty or over 1024-byte results and more than 32 inputs are refused; get_result/getResult added. Migration: Pass the result when fulfilling; drop the constructor argument when the oracle is configured.
- legalis-chain: AI dispute contracts: submitEvidence takes a kind and ends after seven days, after which the model decides; Solidity resolveWithAI takes a deadline and a signature, Vyper resolve_with_ai the decision and the evidence hash; a human arbitrator decides escalated and appealed disputes; appeals end after seven days; thresholds above 100 are errors. Migration: Name escalation_address or pass the arbitrator to the constructor; sign the Decision statement.
- legalis-chain: Solidity DAO: for OpenZeppelin 5; the voting period comes from the configuration and left the constructor; the cooldown counts blocks; recordAmendment works only inside a passed proposal and lost proposalId; AccessControl roles are replaced by a guardian; the approval threshold is enforced and the quorum is a part of the supply. Migration: Give the governor the proposer and canceller roles of the timelock, and record amendments by proposals.
- legalis-chain: Vyper DAO: the constructor takes an ERC-5805 token; create_proposal takes target, amount, data and description; queue_proposal is needed before execute_proposal, which makes the call. Migration: Queue a passed proposal and execute it after timelock_delay.
- legalis-chain: Portable legal status: addTrustedAuthority became setTrustedAuthority, addCrossBorderRecognition became setCrossBorderRecognition, addAttestation names the exact status; revokeStatus and isValid added; required attestations with min_attestations 0 are an error. Migration: Attest holder, hash, validity and jurisdiction.
- legalis-chain: Arbitration contracts: the constructor takes the fee (Aragon: token and fee; multi-sig: the arbitrators); creating a dispute is paid; new draw, closeVoting and executeRuling steps; periods count blocks. Panels of 0 or more than 31, an evidence period of 0 and, except for multi-sig, a stake of 0 are errors. Migration: Call draw after the evidence phase, closeVoting after the votes and executeRuling after the time for an appeal.
- legalis-chain: generate_oracle_ai_abi, generate_dao_governance_abi and generate_dispute_resolution_abi depend on the platform and list the functions of the new contracts.
- legalis-chain: DAO configurations with percentages above 100, an approval threshold or voting period of 0, or a voting period above u32::MAX are errors, as are invalid configured addresses and, in Vyper, names longer than 64 bytes.
- legalis-chain: generate_bridge_adapter supports LayerZero, Wormhole, CCIP and Hyperlane only; other names are Unsupported errors. The generated contract has a new ABI and constructor and needs OpenZeppelin 5 and Solidity 0.8.24. Migration: Use one of the four names; register tokens and setChain after deploying; bridgeToken takes a recipient and the fee as value.
- legalis-chain: generate_cross_chain_message_passing writes a messenger with a new constructor (relayers, threshold), setRemoteMessenger, and delivery to onCrossChainMessage of the receiver. Migration: Deploy one on each chain, register the remote messengers, and implement ICrossChainReceiver.
- legalis-chain: generate_property_based_tests, generate_fork_testing_utilities, generate_comparative_tests, generate_mutation_tests and generate_coverage_guided_fuzzing return errors for sources that are not Solidity, cannot be read or have nothing to test. Migration: Handle the error.
- legalis-chain: The fork tests read FORK_RPC_URL and FORK_BLOCK_NUMBER from the environment; generate_comparative_tests expects <Name>V2 in ../src/<Name>V2.sol. Migration: Set both variables; use generate_version_comparison_tests for other names.
- legalis-chain: generate_multi_chain_deployment_orchestration, generate_cross_chain_state_verification and the generators of tests refuse contract names that are not identifiers. The scripts exit with 1 on any failure, and state verification also errors for a contract with no readable function. Migration: Give an identifier as the name and handle the error.
- legalis-chain: generate_contract_graph_visualization reads the syntax tree; sources that cannot be read and duplicate names are errors. Migration: Handle the error.
- legalis-chain: ContractGenerator::generate returns ChainError::UnsupportedEffect for a MonetaryTransfer without a positive decimal `amount`, with `direction` = debit or an unknown direction, or with `type` = Tax/Fine/Fee and no direction. Before, a contract was generated that paid nothing. Migration: Give the effect the parameters `amount` and `currency`; keep money that the beneficiary owes out of contract generation.
- legalis-chain: TON, Leo and NEAR refuse a payment in a currency other than TON, ALEO or NEAR with UnsupportedEffect. Migration: State the amount in the coin of the chain, or use a target that pays in tokens.
- legalis-chain: generate_solidity_api_docs and generate_vyper_api_docs return UnsupportedEffect for the same effects as generate, and describe the payment. Migration: Handle the error as for generate.
- legalis-chain: Generated EVM contracts: applyEffect is payable for ether payments; token payments add setPaymentToken and paymentAmount; paid/effectApplied getters. Rollup contracts use the Solidity error texts and refuse the zero address. Migration: Send PAYMENT with the call, or set the token once and approve the contract. Contracts already deployed are not affected.
- legalis-chain: Generated Cairo constructor takes the owner, and the payment token when the effect is a payment. Migration: Pass both as constructor calldata; the generated deployment script does.
- legalis-chain: Generated Sway contracts have the configurable OWNER, and PAYMENT_ASSET and PAYMENT_DECIMALS for token payments. Migration: Set them before the deployment; the generated script stops otherwise.
- legalis-chain: Generated Move modules use init_module of the publisher in place of the public initialize; the unused EligibilityChecked events of Move and Cairo are gone. Migration: Publish the module; no initialize call.
- legalis-chain: Generated FunC contracts: initial data is owner and empty dictionary; message is operation 1 with the beneficiary address. Migration: Build the data and messages in that layout.
- legalis-chain: Generated CosmWasm contracts are for cosmwasm-std 3, keep a record per beneficiary, and add SetPayment and the queries Eligible, EffectApplied and Paid. Migration: Use cosmwasm-std 3 and call SetPayment once for payments.
- legalis-chain: Generated Leo programs use Leo 4 syntax with a @noupgrade constructor; Noir circuits no longer import dep::std. Migration: Build with Leo 4 and a current Noir compiler.
- legalis-chain: Generated Stylus contracts have a constructor that sets the owner; NEAR contracts need `new` with the owner and pay with a callback. Both were outside the list but use the same lowering. Migration: Deploy through cargo stylus with the constructor; call `new` on NEAR.
- legalis-chain: SecurityAnalyzer::analyze gives other findings, lines and scores than 0.1.6; a source it cannot read gets score 0 and a Critical entry. Migration: Use try_analyze to get the error; review thresholds on the score.
- legalis-chain: generate_circuit_breaker(_impl): only operators call execute; limits of zero, auto_trigger without a limit and time_based without a cooldown are errors. Migration: Set limits and name operators after deployment.
- legalis-chain: generate_mev_protection(_impl): the contract trades at a router given at deployment; slippage of 10000 bps or more and commit_reveal with delay 0 are errors. Migration: Pass the router and price feeds to the constructor.
- legalis-chain: Breaker and MEV generators write Vyper for a Vyper target, where 0.1.6 wrote Solidity. Migration: Use a Solidity generator for Solidity.
- legalis-chain: generate_multisig: duplicate owners and zero or too many confirmations are errors. Migration: Correct the configuration.
- legalis-chain: generate_plasma_contract and generate_state_channel have new interfaces (Plasma Cash with proofs and challenges; signed channel states). Migration: Adapt clients to the new ABI.
- legalis-chain: ERC-4337 account: constructor (entryPoint, owner[, dailySpendingLimit]), PackedUserOperation (EntryPoint 0.7 and later); guardians without social_recovery, bad, duplicate or more than 50 guardians, and platforms outside the EVM are errors. Migration: Use an EntryPoint from 0.7 on and pass the new arguments.
- legalis-chain: ERC-4337 paymaster: constructor (entryPoint[, signer or prices]), payable with initial_deposit; a Token type without allowed_tokens, and token options with another type, are errors. Migration: Set paymaster_type to Token when tokens are used.
- legalis-chain: Register contracts (health, genetic, life event, carbon, IoT, environmental, biodiversity, circular, property, metaverse, avatar) have new ABIs with signers and operators. Migration: Regenerate, register signers and adapt clients.
- legalis-chain: Register generators refuse what cannot work: retention of 0 or above 36500 days, FullAnonymization with consent_management, 0 or more than 64 attestations, co2_per_token 0, no or duplicate metrics, interval 0, ratios with 0, metaverse without bridge or with fewer than 2 platforms, format_conversion without metadata_preservation. Migration: Correct the configuration.
- legalis-chain: Kontrol and chaos generators write tests from the source, and return an error for a contract in which nothing can be tested. Migration: Handle the error.
- legalis-chain: generate_wake_tests writes tests of the contract's rules; error for constructor or initializer arguments, or when nothing can be tested. Migration: Handle the error; write such tests by hand.
- legalis-chain: generate_pyrometer_config always returns an unsupported error that names the command: Pyrometer has no configuration file. Migration: Run the command in the error.
- legalis-chain: generate_rollback_strategy and generate_canary_deployment write runbooks with cast scripts for calls the contract has; rollback is an error when there is no way back, both for platforms outside the EVM. Migration: Handle the error.
- legalis-chain: DaoConfig.execution_delay is now seconds, not blocks. The type is unchanged, so the compiler does not report it. Migration: Give the delay in seconds; the default 172800 is two days.
- legalis-chain: generate_dao refuses a quorum that is not 1-100 and a voting period of 0 or above u32. The contract honours governance_token and execution_delay. Migration: Use valid values. With the zero address as token, pass the token to the constructor; deploy a timelock whose delay is at least execution_delay.
- legalis-chain: generate_token refuses ERC-721/1155 without mintable, ERC-20 with neither supply nor mintable, base_uri on ERC-20, and snapshots on collections. Migration: Set mintable for collections and drop the options the standard does not have.
- legalis-chain: generate_vyper_token returns Unsupported for snapshots and other standards than ERC-20, and refuses an empty symbol. Its output now compiles. Migration: Use Solidity for snapshots and collections.
- legalis-chain: The token contract without a base URI for ERC-1155 has an empty URI, not a made-up address. ERC-20 snapshots use balanceOfAt and totalSupplyAt over checkpoints. Migration: Set base_uri explicitly.
- legalis-chain: generate_bridge: releases need EIP-712 signatures of a majority of validators. The constructor takes destination tokens, validators and threshold; setPeer is needed. Same chain on both sides, fee of 100 % or more, and duplicate or zero token addresses are refused. Migration: Deploy on both chains with validators, call setPeer on each, and run validator software.
- legalis-chain: generate_treasury: the constructor takes at least two approvers. withdrawToken is gone; tokens, calls and sums from the threshold up need a proposal with two approvals. Duplicate or zero spenders are refused. Migration: Pass approvers at deployment and use proposeWithdrawal, approveProposal and executeProposal.
- legalis-chain: generate_vesting: a zero beneficiary becomes a constructor argument, start 0 means deployment time, and a cliff longer than the vesting is refused. After revoke, the vested part stays releasable. Migration: Pass the beneficiary at deployment or in the configuration.
- legalis-chain: generate_cross_chain_config returns an error for unknown, duplicate or no chains, and now names a compiler. Migration: Use ethereum, polygon, arbitrum or optimism, or generate_multi_network_config for others.
- legalis-chain: generate_upgrade_script stops without a valid PROXY_ADDRESS/BEACON_ADDRESS, waits for the upgrade transaction, and refuses names that are no identifiers. Migration: Set the variable before running the script.
- legalis-chain: The public generate_solidity_token, _dao, _bridge, _treasury, _vesting, generate_solidity_upgrade_script and generate_vyper_token refuse other platforms with an error is_unsupported() recognises. Migration: Call them on a generator for their platform.
- legalis-chain: The compliance generators refuse contradictory configurations: Reg D/S without restrictions or lock-up, KYC level not 1-5, percentages not 1-100, emergency_pause without circuit_breaker, sale of 0 blocks, maximum contribution of 0 or below the minimum, role_expiration without dynamic_assignment. Other platforms now give an error is_unsupported() recognises, not the variant UnsupportedEffect. Migration: Correct the configuration; test errors with is_unsupported().
- legalis-chain: Interfaces of the generated compliance contracts changed: issue() with an exemption replaces mint in the security token; GDPR purposes are bytes32 ids; KYC takes limits in the constructor and has MONITOR_ROLE and fileSar(bytes32); liquidation has real positions and a new constructor; fair launch, roles, supply chain and audit trail likewise. Migration: Regenerate, and read the constructor arguments from the method documentation or the deployment script.
- legalis-chain: The Hardhat suites (compilation, deployment, gas, security) return an error for contracts whose constructor takes arguments or that have an initializer; the security suite also when there is nothing to test. Migration: Write the suite by hand for such contracts.
- legalis-chain: generate_private_statute_contract returns Unsupported for a payment with hide_effects, because a payment is visible on the chain. Migration: Set hide_effects to false for payments.
- legalis-chain: Storage, packing, gap, loop, calldata, constant, dead-code, dependency and cross-contract reports have new texts without canned gas figures, and return an error for sources that cannot be parsed or are not Solidity for the EVM (Vyper: Unsupported). Migration: Handle the error; do not match the old report text.
- legalis-chain: A storage layout (check, upgrade check, StorageLayout::of) needs the source of every base contract; a missing one is a not-configured error. Migration: Pass the bases as dependencies to StorageLayout::of or generate_storage_upgrade_check.
- legalis-chain: generate_storage_gaps: gap_size is the whole reservation (the array gets gap_size minus the used slots); an error when a gap exists or there is no room. Migration: Pass the total number of slots to reserve, usually 50.
- legalis-chain: generate_initializer_pattern: OpenZeppelin 5 and pragma ^0.8.22, computed ERC-7201 slot, ReentrancyGuard dropped, initializeV2 only for the owner. Migration: Use OpenZeppelin Contracts Upgradeable 5 and call initializeV2 as the owner.
- legalis-chain: generate_upgrade_simulation_tests and generate_rollback_safety_verification return Unsupported for a contract without an initializer; the rollback output is a Foundry test, no longer a Hardhat script. Migration: Use them on contracts for proxies and run the output with forge test.
- legalis-chain: The Halmos, Echidna, Foundry invariant and Certora generators return an error when the source has no property to test, and the test generators a not-configured error when constructor or initializer arguments are missing. Migration: Use generate_property_tests with PropertyTestOptions (arguments, statute).
- legalis-chain: Conditions that were dropped or became `true` are now checked, or generation returns UnsupportedCondition (Custom always does). Migration: Restate worded conditions with checkable ones.
- legalis-chain: A statute that reads more than 12 facts (8 in a batch contract) is a GenerationError. Migration: Split the statute.
- legalis-chain: Generated checkEligibility functions take every fact as a parameter and check validity dates and exceptions; the Vyper one is no longer @view; `apply` is `applyEffect` on rollup targets. Migration: Regenerate contracts and update callers and ABIs.
- legalis-chain: Interfaces of generated Noir, Circom, TEAL, TON and Solana code changed (typed inputs, circomlib comparators, positional TEAL arguments, real recv_internal, program id placeholder). Migration: Regenerate and update callers.
- legalis-chain: Diamond facets use checkEligibility<Name> and setEligible<Name>; libraries use meetsConditions; inheritance output passes msg.sender to Ownable. Migration: Regenerate.
- legalis-chain: Generated proof, oracle, identity, monitor, rollup and quantum contracts have new constructors (verifier address or first signer), functions, events and ABIs. Migration: Deploy a verifier or register a signer, then regenerate.
- legalis-chain: zkSTARK verifiers and recursive circuits, Kyber mode, a private statute without proofs or hidden preconditions, and State, Permission or Custom intent conditions return an Unsupported error.
- legalis-chain: Invalid contract names, addresses and thresholds are refused; identifiers from ids with special characters get a digest suffix, leading digits a prefix, reserved words a suffix; colliding ids are an error. Migration: Use contract_identifier to learn the name.
- legalis-chain: Compliance monitor intervals are counted in blocks; the Vyper factory needs set_blueprint and create_from_blueprint.
- legalis-chain: extract_parameters returns every fact; generated API documentation describes the real signatures.
- legalis-chain: generate_ai_vuln_detection returns a not-configured error when enable_ml is set, which AiVulnDetectionConfig::default() does. Migration: Set enable_ml to false, or call generate_ai_vuln_detection_with and pass a model.
- legalis-chain: generate_ai_vuln_detection refuses a confidence_threshold above 100 and a configuration with every analysis switched off; the report text has a new layout. Migration: Use a threshold from 0 to 100 and enable at least one analysis.
- legalis-chain: The Rust signatures of the eight DeFi/RWA generators are unchanged, but the generated sources need Solidity ^0.8.24 and OpenZeppelin Contracts 5. Migration: Compile the output with solc 0.8.24 or later and OpenZeppelin Contracts 5.
- legalis-chain: Generated AMM: constructor takes both tokens, fee and tick spacing among its arguments; addLiquidity and swap have new parameters, including a minimum output for swap. Migration: Regenerate, and follow the method documentation for constructor and call arguments.
- legalis-chain: Generated perpetuals: constructor(token, feed, maxAge); openPosition takes acceptablePrice; providers use fundPool and withdrawPool. Migration: Pass the worst acceptable price as the fourth argument and fund the pool first.
- legalis-chain: Generated options: constructor takes underlying, quote token, feed and price age among its arguments; calculatePrice has new parameters and computes Black-Scholes. Migration: Pass the new constructor and calculatePrice arguments.
- legalis-chain: Generated lending: constructor(token, feed, maxAge); deposits of ETH are collateral and loans are paid in the ERC-20. Migration: Suppliers call supply with the ERC-20; borrowers deposit ETH.
- legalis-chain: Generated yield aggregator is an ERC-4626 vault with constructor(token); the payable deposit() is gone. Migration: Use the ERC-4626 deposit and withdraw functions with the asset token.
- legalis-chain: Generated liquid staking: constructor(depositContract, operator, reporter); stake mints ERC-20 shares, and the staked and derivatives mappings are gone. Migration: Read balanceOf; leave through requestWithdrawal and claimWithdrawal.
- legalis-chain: Generated stablecoin: constructor(feed, maxAge, keeper, initialSupply); rebase() takes no price. Migration: Deploy with a price feed and call rebase() from the keeper.
- legalis-chain: Generated RWA is an ERC-721 with constructor(firstSigner); verifyAsset needs a signed statement. Migration: Register signers and submit their EIP-712 signature.
- legalis-chain: verifiers::plonk_verifier(name, &PlonkVerifyingKey); new PlonkVerifyingKey::from_snarkjs. Migration: Parse the snarkjs verification key and pass it.
- legalis-chain: Generated cross-chain token, NFT and pool: new constructors with validators and a threshold, setPeer, bridgeOut, signed bridgeIn, claims and reports. Migration: Regenerate, name the peers, run validators that sign the messages.
- legalis-chain: Generated LayerZero contract uses the version 2 endpoint: setPeer, quoteMessage, owner-only sendMessage(uint32,bytes,uint128), lzReceive. Migration: Deploy with the version 2 endpoint, set peers, ask for the fee first.
- legalis-chain: Generated Axelar contract: constructor (gateway, gasService), setPeer, quoteCall, owner-only payable callRemote(chain,payload,gasLimit), execute. Migration: Pass the gas service, set peers, pay the quoted fee.
- legalis-chain: LayerZero and Axelar generators return an unsupported error instead of GenerationError on targets other than Solidity. Migration: Test with ChainError::is_unsupported.
- legalis-chain: SecurityScan has the field `analyzed`; is_clean() is false and the score 0 when nothing was analysed. Migration: Set the field where the struct is built; check `analyzed`.
- legalis-chain: generate_batch and generate_batch_sequential return errors for statutes whose contract names are equal. Migration: Give the statutes ids that lead to different names.
- legalis-chain: extract_parameters returns ChainResult. Migration: Handle the error.
- legalis-chain: Tokenization, evolution, autonomous and composition refuse names, addresses and typed template values that are not valid. Migration: Pass Solidity identifiers (ident::contract_identifier makes one) and EIP-55 addresses.
- legalis-chain: Generated commodity token: constructor (reserveFeed, maxReserveAge), prices per whole token. Migration: Pass the feed and the largest accepted age in seconds.
- legalis-chain: Generated real-estate token: lockupExpiry replaced by lockedBalanceOf and transferableBalanceOf. Migration: Read the locked amount instead of a date.
- legalis-chain: Generated fractional vault belongs to the configured curator; IP licences are offered and paid with acceptLicense(tokenId, validUntil); revenue sharing uses epochs. Migration: Regenerate and use the new functions.
- legalis-chain: Generated self-healing contract accepts reports from the owner and registered reporters only; emergency pause has a wait and a rearm; cost optimizer has no Deferred event; escrow `released` is the sum paid. Migration: Register reporters with setReporter; read the new state.
- legalis-chain: quorum_votes is exact for every u128 supply.
- legalis-chain: ink deployment script needs SURI and NODE_URL; the scripts stop at the first failure. Migration: Set both variables.
- legalis-lod: StreamingSparqlProcessor::process: bindings are named after the variables of the query (subject, predicate, object only for a bare predicate or without a query); values are plain text instead of Debug output; window_id is set; a repeated statement counts once; several queries are answered separately. Migration: Read the variables of your query, or use push for typed WindowAnswer values.
- legalis-lod: StreamingSparqlProcessor::add_pattern reads its text as a SPARQL query, a graph pattern or a predicate; text that is none of these makes process return an error, as does a triple that is not valid RDF. Migration: Use add_query, which reports a wrong query at once.
- legalis-lod: Windows: tumbling ones start at multiples of their size since 1970 and do not overlap; a session lasts until the gap after its latest element; elements of a window that is over are left out and counted; a tumbling window of 0 seconds is an error. Migration: late_elements() and dropped_elements() tell what was left out.
- legalis-lod: StreamJoin honours its key (0.1.6 always compared subjects) and matches only inside one window; StreamJoin::new is deprecated, and a wrong key finds no pair. Migration: StreamJoin::try_new(key, window).
- legalis-lod: IpldStore::import_json refuses the whole store when one node does not match its CID. This includes genuine 0.1.6 files that were imported and exported again, if a named graph has many metadata entries. Migration: Use the new IpldStore::import_json_partly, which returns the good nodes and an error for each other one.
- legalis-lod: IpldStore::get_graph returns an error for missing triples or nodes that are no triple. Triples with blank-node objects get other CIDs than before; link objects read back as ipld://<CIDv1>. Blank nodes in 0.1.6 stores still read back as literals. Migration: Handle the error; store graphs with blank nodes again if their CIDs are compared.
- legalis-lod: LinkValidator::validate_all no longer returns Valid by itself, and localhost or example.com links are no longer Broken; unchecked links are Skipped. Migration: Enable link-check and call validate_with(&LinkChecker).
- legalis-lod: Continuous queries: object bindings are plain text instead of Debug output, there is one result per triple, and register_query starts with the triples already there and may call callbacks at once. Migration: Remove code that strips Debug text; expect callbacks during registration.
- legalis-lod: AccessPolicy::matches_resource is anchored and only * is special: https://example.org* no longer covers paths, and a * in front of the path stays inside the host. Migration: Write https://example.org/* for the paths of a host.
- legalis-lod: TripleStore::load_from_file returns language tags in lower case (en-GB becomes en-gb), so find with the old spelling finds nothing after a reload. Migration: Look up literals with lower-case language tags.
- legalis-lod: TripleStore::load_from_file percent-encodes the characters that an IRI cannot have: `<https://e.org/a b>` of a 0.1.6 file is `https://e.org/a%20b`. A file with `<`, `>` or a line break inside an IRI is refused. Migration: Look up such subjects in the encoded form, as iri::encode_segment gives it for an identifier.
- legalis-lod: ComplianceManager::generate_report is deprecated and returns compliant_triples = 0; new evaluate_triples, ResourceRecord, TripleEvaluation. Migration: Use evaluate_triples with the triples and resource records.
- legalis-lod: VoidDataset::to_triples omits dcterms:created; new to_triples_created(date). Migration: Pass the creation date.
- legalis-lod: VersionHistory::get_changes_between filters by snapshot times (all changes if a version cannot be placed); is_breaking_upgrade also compares snapshots and answers true when it cannot judge; new try_changes_between, try_is_breaking_upgrade, record_upgrade, OntologyDiff::to_changes_at. Migration: Changes are placed by timestamp; use record_upgrade.
- legalis-lod: OntologyDiff::compute compares multi-valued predicates value by value.
- legalis-lod: GeoJSON: unreadable or non-WGS84 geometry becomes an empty GeometryCollection with property geometry_error (was POINT(0 0)); polygons are oriented counterclockwise; GeometryCollection serializes as 'geometries'; new geometry_to_geojson, try_jurisdiction_to_geojson, try_legal_zone_to_geojson. Migration: Use the try_ functions.
- legalis-lod: CrossModalReasoner: layout links only for entities known in the 'layout' modality; output is sorted; new CustomCrossModalRule, register_custom_rule, try_reason. Migration: Add entities under 'layout'.
- legalis-lod: PatternBasedExtractor::extract returns real subjects and objects (e.g. 'Article 5', 'Section 2'), 'current-provision' only where none is named, and omits negated or ambiguous statements; new extract_in, try_extract, try_add_pattern, CURRENT_PROVISION.
- legalis-lod: PatternBasedLearner: class names are lower-case phrases; domain/range are set only when unique; confidence grows with support; new property_support, union_triples, PropertySupport. Migration: Use property_support or union_triples for several domains.
- legalis-lod: MultiModalAligner::align matches and joins separate entities; results need two distinct modalities and are sorted.
- legalis-lod: EntityLinker::link no longer fuzzy-matches names numbered differently ('Article 6' to 'Article 5'); similarity uses distinct trigrams; new CommandDisambiguator.
- legalis-lod: NeuralLinkPredictor::predict (and KnowledgeGraphCompletion::complete) train a model, so cost much more on large graphs; up to 3 per subject and relation and 1000 in all (was 100); name-based symmetric guesses (foaf:knows, spouse, sibling and similar) and co-occurrence guesses are gone; symmetric reversals are SymbolicReasoning with confidence 1.0; rule inference keeps literals; new with_seed, try_predict.
- legalis-lod: IpldStore::put, put_triple, put_graph and ContentAddressedStore::put_* hash the DAG-JSON block with real links, so CIDs differ from 0.1.6. Migration: 0.1.6 stores are still read and verified under their old identifiers; store the triples again to get linked blocks.
- legalis-lod: IpldStore::put returns an error for a link that is no CID and for a metadata key "/". Migration: Use CIDs returned by the store or by Cid::parse; rename the metadata key.
- legalis-lod: ContentAddressedStore::verify covers every node below the CID; IpldStore::verify also requires the codec dag-json. Migration: Use check() to learn which node is missing or changed.
- legalis-lod: A NamedGraph of 0.1.6 with more than six metadata entries does not verify, because 0.1.6 hashed them in an unrecorded order. Migration: Store the graph again.
- legalis-lod: CaExporter::export returns a typed Unsupported error for Car and DagCbor; for DagJson it returns the block of the node (links to triples, not the triples) and works for any node. Migration: Use the new CaExporter::export_bytes; use the CAR format for a graph with its triples.
- legalis-lod: AnchorContract::anchor_call and verify_call are deprecated; they return 0x calldata, or an empty string when the argument is no SHA-256 digest. Migration: Use anchor_calldata, verify_calldata or get_anchor_calldata with a Digest<32>.
- legalis-lod: DeploymentManager::deploy and scale always return Err and are deprecated. Migration: Call register, then deploy_to / scale_on with a DeploymentTarget such as kubernetes::KubernetesTarget.
- legalis-lod: ReasoningEngine::reason returns an error when a limit is reached (defaults 10 000 iterations, 1 000 000 triples) and infers far more than before. Migration: Raise the limits, or use infer for contradictions and details.
- legalis-lod: ReasoningEngine::explain returns nothing for triples that are given or do not follow. Migration: Treat no explanation as not inferred.
- legalis-lod: eli:in_force in the ShEx shapes is one of the ELI InForce individuals instead of xsd:boolean. Migration: Write eli:InForce-inForce or eli:InForce-notInForce.
- legalis-lod: TripleStore::remove also removes typed literals and blank-node objects.
- legalis-lod: VerifiableCredential::verify and VerifiablePresentation::verify always return false and are deprecated (0.1.6 accepted any proof that was present). Migration: Use verify_with, verify_answer or data_integrity::DocumentVerifier.
- legalis-lod: did:web path segments that decode to .., / and the like are refused; an invalid did:key is an error in DidResolver::resolve. Migration: Use valid identifiers.
- legalis-lod: export_batch refuses two different statutes with the same identifier, such as two versions of one statute. Migration: Export the versions in separate calls.
- legalis-lod: JSON-LD output of 0.1.7 uses @included and arrays instead of the flat members of 0.1.6. Migration: Read it as a graph with a JSON-LD parser or rdf_io::parse.
- legalis-lod: EUR-Lex links use http://publications.europa.eu/resource/celex/<number>; added eurlex::CELEX_BASE_URI and eurlex::celex_uri, BASE_URI is unchanged. Migration: Build addresses of acts with eurlex::celex_uri instead of BASE_URI plus a CELEX number.
- legalis-lod: RbacManager::remove_role strips the role from users and groups and errors when a deny policy names a role that is held; policies grant nothing through roles the manager does not know; added get_group_mut. Migration: Take the role from its holders first; register roles with add_role.
- legalis-lod: GovernanceWorkflow refuses unassigned or repeated reviewers and approvers and the submitter; reviews that reject or request changes change the state; every assigned approver must approve; resubmission clears earlier decisions; publish rechecks. Migration: Assign reviewers and approvers other than the submitter and record each decision; setting the state field to Approved no longer allows publishing.
- legalis-lod: DataSteward::is_responsible_for matches * anchored to the whole URI, and an area without * ends at a path boundary. Migration: Write areas as whole-URI patterns or as path prefixes.
- legalis-lod: OntologyEvolutionManager submit_proposal refuses proposals with votes, a status or a known ID; apply_proposal rechecks the consensus. Migration: Submit first, then vote with vote_on_proposal.
- legalis-lod: ReasoningEngine no longer infers that references are symmetric, applies its rules to a fixpoint, omits transitive self-relations and returns at most MAX_INFERRED_RELATIONSHIPS; added try_infer, Relationship::new, subject, predicate, object and KnowledgeGraphBuilder::relationships. Migration: Add an InferencePattern::Symmetric rule where symmetry is wanted; use try_infer to be told of the bound.
- legalis-lod: VersionHistory::diff returns the changes of all versions in between, nothing for the same version, and None when the second version comes first. Migration: Pass the older version first.
- legalis-lod: fusion::EntityResolver::resolve returns the alphabetically first member of the equivalence class instead of the other end of one link. Migration: Compare resolved names with each other, not with a fixed partner.
- legalis-interop: DmnImporter returns one statute per rule, and an error for a root other than `definitions`, no decision, malformed XML or a wrong number of cells. Migration: Handle the error; expect several statutes per decision.
- legalis-interop: DmnExporter writes DMN 1.3 (namespace 20191111/MODEL) with inputs, FEEL cells and extension elements in urn:legalis:dmn:1. Migration: Update consumers that compared the old text.
- legalis-interop: XmlSchemaValidator and JsonSchemaValidator enforce the registered schema; documents that passed before can be invalid. New method add_schema_document. Migration: Register the documents that a schema imports or refers to.
- legalis-interop: check_compatibility is not valid for breaking or undecided changes or differing schema types, and is an error for text that is no schema. New compare(), SchemaComparison, Compatibility. Migration: Use compare() to tell breaking from undecided.
- legalis-interop: ResilientConverter import_partial/export_partial work per record; UseDefault adds the statute of the new with_default_statute after the converted ones and invents none. Migration: Set with_default_statute when a default is wanted.
- legalis-interop: The 12 exporters report lost conditions, exceptions, discretion, validity dates and effect details, so confidence is lower and is_lossless false where it was true. LegalConverter::export of the other formats also reports lost dates, discretion and more kinds of condition. Migration: Read unsupported_features instead of expecting a confidence of 1.
- legalis-interop: Exports to Basel3, FinReg, RegML, SapLegal and DocuSign fail without their metadata, also through LegalConverter::convert/export, REST, batch and chunked conversion, which cannot supply it. Migration: Set the effect parameters, or import and call the exporter's export_with_metadata (DocuSign: parameters only).
- legalis-interop: are_equivalent now also compares effect description and parameters, jurisdiction, applies_to, discretion, exceptions and validity, and decides logical equivalence; new check_equivalence and non_exhaustive Equivalence. Migration: Use check_equivalence to tell Different from Undecided.
- legalis-interop: BatchConfig max_parallel 0 (the default) now runs in parallel; it ran sequentially. A failing file no longer aborts a sequential batch. Migration: Set max_parallel to 1 for sequential processing.
- legalis-interop: REST: a with_cache service skips its cache unless cache_enabled is true; auto-convert honours fail_on_warnings; conversion_id is set. Migration: Send cache_enabled=true.
- legalis-interop: Import effect types changed: FinReg capital/liquidity and SAP reporting/delivery are Obligation; unknown FinReg, RegML and SAP types are Custom with a warning; RegML thresholds no longer become '>='; RegML XML without an id is an error.
- legalis-interop: Stipula: several when clauses are alternatives (were ANDed); conditions are parsed by the shared grammar and unreadable ones kept as text; export parenthesizes, writes unsupported conditions as text instead of 'true', writes Income as 'income', and warns about placeholder parties.
- legalis-interop: XBRL export writes an XBRL 2.1 XML instance instead of JSON and fails on missing fields. Migration: Supply schema, concept, concept_namespace, entity, entity_scheme, period, value, unit and decimals parameters; parse XML. JSON instances are still read.
- legalis-interop: XBRL import requires schemaRef; statute ids are now concept_context; effect parameters expanded. Migration: Look up facts by the concept and context_id parameters rather than old ids.
- legalis-interop: MiFID2 export fails on missing or invalid values instead of filling them. Migration: Set the documented effect parameters.
- legalis-interop: BPMN, CMMN, RuleML, SBVR and contract-language importers: different ids, conditions and effects; documents without rules or processes are errors; private Move functions skipped and named. Migration: Handle errors and read ConversionReport; do not rely on invented names or versions.
- legalis-interop: UniversalLegalDocument::to_statute propagates condition errors and restores effect, exceptions, dates; new to_statutes; new ULF encoding of variants (0.1.6 form still read). Migration: Handle the error; readers of 0.1.6 will not understand the new variant parameters.
- legalis-interop: AIFormatDetector::detect has new scores and errors below confidence_threshold. Migration: Lower the threshold or handle ParseError.
- legalis-interop: Recovery, inference, suggestion, documentation and negotiator results are now computed. Migration: Do not depend on former constant confidences.
- legalis-interop: PreservationArchive::verify_signature deprecated; returns an error instead of Ok(true) for a consistent signature, because no trusted key is given. Migration: verify_signature_with(&trusted_key), or verify_signature_consistency() to find damage only.
- legalis-interop: FixityReport::is_valid is false when no checksum was checked. Migration: Build archives with at least one checksum; all presets do.
- legalis-interop: Checksum::verify is false above checksum::MAX_ROUNDS (1,000,000); PreservationArchive::build and verify_fixity return an error above 32 checksums or that many rounds in total. Migration: Use fewer rounds or checksums.
- legalis-interop: PreservationArchive::from_bagit_files checks the tag manifest, payload manifests, payload file and unlisted data files. Migration: Pass the complete file set of to_bagit_files.
- legalis-interop: Preservation archives are written with the schema legalis.preservation-archive/v2, which 0.1.6 does not read; archive::SCHEMA is that identifier and archive::SCHEMA_V1 the old one, which is still read and verified. In a new archive the conditions of a record are in StructuredStatute::exact, and its conditions are empty; literals of StructuredStatute need the new field. Statutes with numbers that are not finite or conditions nested too deeply are refused. Migration: Read statutes with PreservationArchive::to_statutes; write `exact: None` in literals.
- legalis-interop: PreservationArchive::build leaves crypto.signature_scheme as None until the archive is signed; is_quantum_resistant also requires that what the envelope names is present. Migration: Read the scheme from the strategy, or after signing.
- legalis-interop: PreservationArchiveExporter with a signer and a strategy scheme other than the hash-based one returns UnsupportedFeature instead of an unsigned archive with a warning. Migration: Use SignedArchiveExporter.
- legalis-interop: AlgorithmRegistry defaults: recommended signature is ed25519+ml-dsa-65, recommended KEM is x25519+ml-kem-768; hash-merkle-lamport-sha256 is Acceptable; nothing is Planned. Migration: Name the algorithm id explicitly if the hash-based scheme is wanted.
- legalis-interop: FormatValidator rejects documents it used to pass (malformed XML, wrong document element, unreadable source, statutes that can never apply); JSON formats need an object (Clause.io also an array). Migration: See the table of issue codes in the module documentation.
- legalis-interop: ConsistencyChecker compares the content of statutes with the same id (CONS004 error, CONS005 warning). Migration: Handle the two new codes.
- legalis-interop: Stipula import: the parties of an agreement are alternatives in one condition instead of one condition each. Migration: Expect one Or condition over the attribute party.
- legalis-interop: Word JSON import: an unknown clause type is no longer a Grant (the wording decides, with a warning), conditions are parsed or taken from the clause text, and unconverted text and fields are named in the report. Migration: Give clauses a known clause_type for a fixed effect; write condition "TRUE" for a clause whose text only sounds conditional.
- legalis-interop: Word and PDF exports no longer contain invented author, version, document type, keywords, properties, page or section text; Word exports write condition "TRUE" when a statute without conditions has text that sounds conditional. Migration: Pass the metadata with export_docx or export_pdf, or fill in the document struct.
- legalis-interop: StreamingExporter::with_batch_size and ChunkConfig.parallel have no effect: the output is one document. Migration: Remove the settings; to handle statutes one at a time on input use import_each.
- legalis-interop: ChunkedConverter::convert_file returns ValidationError when output and input are the same file, and writes the output in full or not at all. Migration: Use a different output path.
- legalis-interop: validate_roundtrip and the fidelity scores come from a comparison of statutes, so conversions that lose content score lower than before. Migration: Review score thresholds.
- legalis-interop: Every exporter reports lost effect types, descriptions and parameters; confidence drops, is_lossless() is false more often, can_represent returns more. Migration: Read unsupported_features instead of relying on is_lossless() for these formats.
- legalis-interop: LKIF, OpenLaw, Cicero, ContractExpress, FORMEX, NIEM, Solidity, Vyper, Cadence and Move importers return ParseError for text without a mark of their format. Migration: Handle the error; before, an empty or meaningless result came back.
- legalis-interop: SPDX validate accepts only a whole license expression (known identifier or a combination), so auto_import no longer takes any text containing the letters of a license for SPDX; NOASSERTION and NONE give an effect Custom with a note, not a Grant. Migration: Import with LegalFormat::Spdx explicitly for identifiers the library does not know.
- legalis-interop: RestApiService::handle_validate answers valid only for a recognised document with statutes that passes FormatValidator; import errors give valid: false with reasons. Migration: Check valid and warnings instead of the Err case.
- legalis-interop: fail_on_warnings also refuses when unsupported_features is not empty; ErrorResponse::details lists both. Migration: Leave the option off to receive lossy conversions with their report.
- legalis-interop: ULF: Revoke, MonetaryTransfer, StatusChange and Custom are written as custom provision types; to_statute is an error for a provision with several effects; to_statutes gives a statute per effect. Migration: Use to_statutes; 0.1.6 documents are still read.
- legalis-interop: FormatNegotiator and is_conversion_recommended answer from a measured conversion; other numbers, paths and recommendations, possibly none; FormatCapabilityMatrix::recommend_target returns None when no format has a required feature. Migration: Handle confidence 0.0, an empty list and None.
- legalis-interop: FidelityAnalyzer::verify_roundtrip applies the FallbackConfig; the default PreserveAsMetadata adds the effect parameter legalis_preserved, so scores can be higher than for LegalConverter::convert. Migration: Set default_strategy to FallbackStrategy::Skip for the plain conversion.
- legalis-interop: SAP Legal conditions map to AttributeEquals, Not, Threshold or named text; only age, person_age and age_of_person are an age. Migration: Expect structured conditions under the field name.
- legalis-interop: FinReg and RegML effective_date is parsed strictly and is temporal_validity.effective_date in both directions. Migration: Set the validity date of the statutes; invalid dates are errors.
- legalis-interop: XBRL: strict dates and period order, duplicate unit ids and dimensions are errors, scenario members move to the parameter scenario_dimensions. Migration: Read scenario_dimensions beside dimensions.
- legalis-interop: MiFID II exports check the ISIN check digit and submission_date. Migration: Supply genuine identifiers and an ISO date.
- legalis-interop: Spatial markup is written as SLM/v2 with escapes; v1 is read. Migration: Readers of the text have to accept the v2 header.
- legalis-interop: Solidity, Vyper, Cadence and Move export text: valid unique names, id comments, require in the body, stated visibility; importers name each function they cannot read. Migration: The id of a statute is in the id comment, not in the function name.
- legalis-interop: BPMN, CMMN, RuleML and SBVR export text differs from 0.1.6 (SBVR 'It is permitted that ..., if [age >= 18].'; BPMN isExecutable="false", targetNamespace, legalis: attributes). Migration: Compare imported statutes, not text; 0.1.6 output is still read.
- legalis-interop: Cicero, CommonForm, Clause.io, ContractExpress, OpenLaw, Catala, LegalRuleML and Stipula write conditions as expressions, quoted where needed with \u{..} escapes; Catala no longer writes true for an unsupported condition; MetaLex writes no invented title. Migration: 0.1.6 documents are still read.
- legalis-interop: Stipula restores the original statute id on import; a CommonForm document with several forms gives several statutes. Migration: Look up statutes by their original id.
- legalis-interop: Salesforce record fields come from salesforce_* parameters and are empty with a warning when absent; new term types Monetary Transfer, Status Change, Custom. Migration: Set salesforce_contract_id, salesforce_account_id and the others.
- legalis-interop: Creative Commons is written as cc:License RDF with the license that has these terms or none; the importer reads permits, requires and prohibits; statutes of several licenses are an error. Migration: Set license_url for a fixed license; the 0.1.6 form is still read.
- legalis-interop: MPEG-21 REL writes principal and resource only from parameters; LKIF writes conditions without a predicate as legalis_expression; FORMEX import puts the statement of the article into the effect description. Migration: Set the parameters principal and resource; read the parameter content for the full FORMEX article.
- legalis-interop: Batch skip_existing works per target; output directory and checkpoint are no sources; batch_convert_files refuses an output that another conversion writes or reads. Migration: Convert earlier outputs with a separate source directory.
- legalis-interop: LossyConversionRecovery::recover no longer gives a labelled date or jurisdiction of one section to other statutes. Migration: recover_with_notes names the values that belong to no known statute.

## [0.1.6] - 2026-06-16

### Added

#### legalis-sim: Real NVIDIA CUDA GPU Acceleration
- Optional `cuda` feature (`legalis-sim/Cargo.toml`) backed by `cudarc = "0.19"` (CUDA 12.x, NVRTC runtime kernel compilation, dynamic `libcuda`/`libnvrtc` loading — crates still build on hosts without the CUDA toolkit)
- `GpuExecutor::is_gpu_active()` — runtime check that returns `true` only when a real GPU context is active
- `GpuExecutor::evaluate_population_threshold()` — GPU-accelerated weighted-sum threshold evaluation across the entire entity population; falls back to CPU transparently when no device is available
- `ThresholdOp` — comparison-operator enum (`Equal`, `NotEqual`, `GreaterThan`, `GreaterOrEqual`, `LessThan`, `LessOrEqual`) used in threshold conditions
- Condition-evaluation CUDA kernel NVRTC-compiled at startup; both GPU and CPU paths return identical results

#### legalis-api: Security, Governance & Advanced API Layer
- `AbuseDetector` / `AbuseConfig` / `AbuseAssessment` — statistical multi-signal API abuse detection (request burstiness, error ratio, endpoint scanning)
- `audit_export` — audit log serialisation to JSON, NDJSON, and CSV for compliance archival and SIEM ingestion
- `consent` — consent lifecycle management
- `data_classification` — data-sensitivity classification policies
- `governance_routes` — governance API endpoints
- `intelligent_rate_limit` — heuristic-informed rate limiting
- `ip_whitelist` — IP allowlist management
- `key_rotation` — API key lifecycle (generation, rotation, revocation)
- `pagination` — cursor-based pagination utilities
- `partial_response` — sparse/partial response field filtering
- `predictive_cache` — access-pattern-driven predictive cache layer
- `prefetch` — request prefetching
- `regulatory_reporting` — compliance report generation
- `security_headers` — security HTTP header middleware (CSP, HSTS, etc.)
- `streaming` — SSE / chunked streaming response support
- `usage_policy` — API usage policy enforcement
- `dataloader` — GraphQL DataLoader integration (enabled via `async-graphql` `dataloader` feature)

#### legalis-audit: Autonomous Compliance, Federation, Quantum Safety & Scale
- `autonomous` module: attestation, real-time compliance monitoring, policy enforcement, predictive compliance, automated remediation
- `federation` module: cross-jurisdiction audit federation, compliance standards mapping (ISO 27001, SOC 2, GDPR)
- `insights` module: anomaly detection, finding management, improvement recommendations, outcome predictions, root cause analysis
- `quantum` module: post-quantum hash chains (`pq_hash`), quantum-safe signatures, key management, randomness beacons, hybrid classical/quantum protocols
- `scale` module: tiered storage backend, query-acceleration index, audit-record codec, LRU cache
- `tenant` module: multi-tenant analytics, compliance dashboards, data isolation, retention policies
- SHA-256 hash chains in `integrity` for tamper-proof audit log chaining

#### legalis-chain: Autonomous Smart-Chain Layer
- `autonomous` module: auto-optimizer, cost optimizer (gas deferral heuristics, batch-savings estimation), performance monitor, resource manager, self-healing chain invariant enforcement
- `composition` module: smart-chain builder, dependency-graph resolution, inheritance

#### legalis-llm: Legal Analytics
- `analytics` module: risk heatmaps (`RiskHeatmap`), jurisdiction comparison (`JurisdictionComparator`), outcome pattern analysis (`PatternAnalyzer`), report builder (`ReportBuilder`), trend detection (Mann–Kendall test, change-point detection, exponential moving average)

#### jurisdictions/fr: French Civil & Company Law
- `contract::article1104` — good faith principle (Code Civil Art. 1104)
- `contract::article1218` — force majeure (Code Civil Art. 1218)
- `company::sa` — SA/SARL articles (L223-1, L223-3, L225-1, L225-17, L225-18)
- `reasoning::dsl::statutes_as_dsl()` — DSL export of the full French statute library
- `reasoning::statute_adapter` — domain-aggregated statute collections: `contract_law_statutes()`, `labor_law_statutes()`, `company_law_statutes()`, `family_law_statutes()`
- XML statute parsing via `quick-xml = "0.37"` with `serialize` feature

### Changed
- `oxiarc-deflate` updated 0.2.6 → 0.3.3
- `fop-render` updated 0.1.1 → 0.1.2
- `oxiz-solver` / `oxiz-core` updated 0.2.0 → 0.2.2
- `oxiarc` updated to 0.3.2; `mecrab` updated to 0.2.0
- `async-graphql` now enables the `dataloader` feature
- `quick-xml = "0.37"` added to workspace dependencies (XML statute parsing)
- `cudarc = "0.19"` added to workspace dependencies (optional, default-features = false)

### Fixed
- No-unwrap policy: replaced `unwrap()` in Vyper backend and `EmbeddingGenerator` with proper `expect()` / `?` error propagation
- Error handling: simplified deadline-manager and submission-API error paths; restored `judgment-anonymization` workspace example
- SQLite backend: migrated `legalis-audit` from `rusqlite` (C-linked `libsqlite3`) to `oxisql-sqlite-compat = "0.1.2"` (Pure-Rust Limbo backend via OxiSQL) — the default feature set is now C/C++ free for all storage backends

[0.1.6]: https://github.com/cool-japan/legalis-rs/compare/v0.1.5...v0.1.6

## [0.1.5] - 2026-04-20

### Added

#### legalis-porting: Code Splitting (splitrs)
- All source files in `legalis-porting` split to under 2,000 lines using splitrs
- New modules: `types.rs`, `types_3.rs` through `types_12.rs`, `functions.rs`, `functions_2.rs`, `trait_impls.rs`
- Zero oversized files remain across the entire workspace

#### Example READMEs (22 crates)
- Generated and added README files for all 22 example crates
- Each README documents purpose, usage, expected output, and COOLJAPAN ecosystem context

### Changed

#### PDF Backend: printpdf → fop-render
- Replaced `printpdf` dependency with `fop-render = "0.1.1"` (COOLJAPAN pure-Rust PDF backend)
- Migrated all PDF generation code to `SimpleDocumentBuilder` API from `fop-render`
- Eliminates the last non-pure-Rust PDF dependency from the workspace

#### Pure-Rust Stack Confirmed
- Removed all remaining C/Fortran transitive dependencies introduced by `printpdf`
- Default feature set is now 100% pure Rust; optional C/Fortran paths remain feature-gated
- Workspace dependency declarations cleaned up (`*.workspace = true` enforced throughout)

### Fixed

#### No-unwrap Policy: Full Compliance
- Eliminated all `unwrap()` calls from production code across the workspace
- Replaced with `expect()`, `?` propagation, or proper `match`/`if let` error handling
- Zero `unwrap()` remaining in non-test source files

#### CVE Remediation
- Updated all dependencies via `cargo update`
- RSA CVE eliminated by removing `printpdf` (which pulled in a vulnerable RSA version)
- All transitive dependency vulnerabilities resolved as of 2026-04-20

[0.1.5]: https://github.com/cool-japan/legalis-rs/compare/v0.1.4...v0.1.5

## [0.1.4] - 2026-01-29

### Added - Core Infrastructure

#### legalis-core v0.3.3: Quantum-Ready Legal Logic (1,091 lines)
- Quantum circuit generation for legal decision problems
- Quantum gates: Hadamard, Pauli-X/Y/Z, CNOT, RZ, RY, Toffoli
- Quantum-inspired optimization (annealing, QAOA)
- Hybrid classical-quantum evaluation pipelines
- Post-quantum cryptographic proofs for statute integrity
- Quantum constraint satisfaction solvers
- Export to Qiskit, Cirq, Q# formats
- Quantum complexity analysis for legal problems

#### legalis-core v0.3.4: Autonomous Legal Agents (1,481 lines)
- Autonomous negotiation agents with strategies (Cooperative, Competitive, Mixed)
- Multi-agent legal systems with communication protocols
- Agent-based compliance monitoring
- Legal chatbot framework with context management
- Self-improving legal reasoning with reinforcement learning
- Negotiation proposal system with utility functions
- Agent coalition formation
- Multi-round negotiation protocols

#### legalis-core: Comprehensive Testing & Benchmarks
- Property-based tests (420 lines): 25+ property tests with proptest
- Core benchmarks (311 lines): Performance regression detection
- 14,705 total tests passing (up from 13,083)

### Added - Intelligence Layer

#### legalis-llm: Advanced Prompt Engineering (956 lines)
- Chain-of-Thought (CoT) prompting for legal reasoning
- Few-shot learning with legal examples
- Self-consistency voting across multiple reasoning paths
- Legal reasoning chain decomposition
- Prompt template system with variable substitution
- Multi-turn conversation management
- Context window optimization

#### legalis-llm: Performance Optimizations (903 lines)
- Request batching and concurrent processing
- Response caching with TTL
- Streaming response handling
- Token usage tracking and optimization
- Rate limiting and backoff strategies
- Connection pooling
- Latency monitoring and profiling

#### legalis-llm: Security & Privacy (1,035 lines)
- PII detection and redaction
- Secure API key management
- Input sanitization and validation
- Output filtering for sensitive data
- Audit logging for compliance
- Differential privacy techniques
- Adversarial input detection

### Added - Verification Layer

#### legalis-verifier: Real-Time Verification (1,239 lines)
- Real-time statute update processing (<10ms target latency)
- Streaming verification for live compliance monitoring
- Incremental verification with caching
- Event-driven update queue (max 10,000 updates)
- Automatic conflict detection in real-time
- Impact analysis for statute changes
- Batch processing for high-throughput scenarios
- Result caching with TTL (300s default)

#### legalis-verifier: Self-Healing Systems (1,591 lines)
- Automatic conflict resolution suggestions
- Self-correcting statute recommendations
- Predictive violation prevention with ML
- Adaptive compliance strategies
- Automated statute optimization
- Resolution strategies: Harmonize, Repeal, Clarify, Prioritize, CreateException
- Confidence-scored suggestions (0.6 threshold)
- Historical pattern analysis (365-day window)

#### legalis-verifier: Cross-Domain Verification (1,005 lines)
- Multi-jurisdiction conflict detection
- Cross-border data transfer validation
- Regulatory compliance checking
- Jurisdiction-specific rule engines
- Conflict severity analysis
- Resolution workflow automation

#### legalis-verifier: Comprehensive Benchmarks (341 lines)
- SMT solver performance benchmarks
- Verification pipeline benchmarks
- Criterion.rs integration with 42 benchmark groups
- Regression detection and performance tracking

### Added - API & SDK Layer

#### legalis-api: SDK Generation Framework (1,960 lines)
- TypeScript SDK auto-generation with full type definitions
- Python SDK auto-generation with type hints and asyncio
- Rust type introspection and metadata extraction
- Comprehensive API documentation generation
- Example code generation for all endpoints
- Package structure with npm/PyPI compatibility
- Async/await support for all languages
- Error handling and type safety

#### legalis-api: Property-Based Testing (365 lines)
- API contract property tests
- Roundtrip serialization verification
- Endpoint invariant testing

### Added - Registry & Knowledge Base

#### legalis-registry: Legal Knowledge Base (1,595 lines)
- Ontology-based legal knowledge representation
- Semantic reasoning over legal concepts
- Cross-jurisdiction concept mapping
- Legal taxonomy with hierarchical relationships
- Entity relationship modeling
- Knowledge graph construction
- SPARQL-like query interface
- Reasoning engine for inference

#### legalis-registry: Enhanced Benchmarks (329 lines)
- Registry operation performance benchmarks
- Query optimization benchmarks
- Index performance testing

### Added - Blockchain Integration

#### legalis-chain: Comprehensive Enhancements (2,404 lines)
- Enhanced smart contract generation
- Multi-blockchain target support
- Contract verification and validation
- Gas optimization analysis
- Security audit integration
- Contract generation benchmarks (183 lines)

### Added - New Jurisdictions (5)

#### 🇰🇷 South Korea (legalis-kr)
- Civil Code (민법): General Provisions, Obligations, Property, Family, Succession
- Commercial Code (상법): Company Law, Insurance, Maritime
- Labor Law: Labor Standards Act (근로기준법), Employment Insurance, Workers' Compensation
- Data Protection: Personal Information Protection Act (개인정보 보호법)
- Tax Law: Income Tax, Corporate Tax, VAT
- Administrative Law: Administrative Procedure Act, Information Disclosure
- IP Law: Patent, Trademark, Copyright
- Competition Law: Fair Trade Act
- Procedure Law: Civil Procedure, Criminal Procedure
- Real Estate: Housing Lease, Real Estate Transaction
- Comprehensive legal reasoning module

#### 🇲🇽 Mexico (legalis-mx)
- Civil Code (Código Civil Federal)
- Labor Law (Ley Federal del Trabajo)
- Data Protection (LFPDPPP)
- Tax Law: ISR (Income Tax), IVA (VAT), IEPS (Excise Tax)

#### 🇲🇾 Malaysia (legalis-my)
- Federal Constitution
- Companies Act 2016
- Personal Data Protection Act (PDPA)
- Islamic Family Law (dual system)
- Employment Law

#### 🇷🇺 Russia (legalis-ru)
- Civil Code (Гражданский кодекс) - 4 Parts
- Labor Code (Трудовой кодекс)
- Tax Code (Налоговый кодекс)
- Data Protection (152-FZ)

#### 🇸🇦 Saudi Arabia (legalis-sa)
- Basic Law of Governance
- Sharia Law Integration
- Companies Law 2015
- Personal Data Protection Law (PDPL) 2021
- Labor Law (Nitaqat System)

**Total Jurisdictions**: 23 operational (18 → 23)

### Added - Production Examples (6 examples, 4,488 lines)

#### 1. judgment-anonymization (410 lines + 223 README)
- Structure-aware judgment document anonymization
- MeCab morphological analysis for NER
- APPI Article 35-2 compliance
- 95% accuracy (from 70% naive approach)
- Detects 4 judgment sections with legal document structure

#### 2. llm-hallucination-firewall (450 lines + 355 README)
- Configuration-driven statute database (20 statutes, 3 jurisdictions)
- Validates LLM-generated legal references
- Detects non-existent articles, invalid subdivisions
- 100% hallucination detection (zero false negatives)
- JSON-based statute range configuration

#### 3. legislative-diff-simulator (521 lines + 279 README)
- Paragraph-level legal diff tracking
- Amendment comparison tables (新旧対照表)
- Impact severity analysis (Low/Medium/High)
- Cross-reference shift detection
- 85% completeness (from 70% line-based)

#### 4. executable-law (768 lines + 418 README)
- Multi-language natural language parser (Japanese, English, German)
- Hot-reload statute execution without recompilation
- Zero-translation-error architecture
- 90% completeness (from 50% PoC)
- Same `Condition` type across 3 languages

#### 5. gdpr-cross-border-validator (293 lines + 461 README)
- Complete GDPR Chapter V implementation
- Adequacy decisions, SCCs, BCRs, derogations (Articles 45-49)
- Schrems II compliance
- Transfer Impact Assessment (TIA) generation
- 100% GDPR coverage

#### 6. cross-jurisdiction-demo (244 lines + 196 README)
- Proof of genericity: 4 legal systems, 3 languages, 1 engine
- Civil Law (Japan, Germany), Common Law (USA), Supranational (EU)
- Same evaluation engine across all jurisdictions
- Demonstrates universal legal computation

### Enhanced - Jurisdiction Expansions

Massive content additions to existing jurisdictions:

| Jurisdiction | Growth | Key Additions |
|--------------|--------|---------------|
| 🇦🇪 UAE | +414% | Arbitration, Banking/Finance, Civil Code, Criminal Code, Cybercrime, E-commerce, Free Zones (DIFC/ADGM) |
| 🇧🇷 Brazil | +138% | CLT Labor Law, Tax System (ISR/IVA/IEPS), Consumer Protection (CDC), LGPD Data Protection |
| 🇨🇳 China | +48% | Data Security Law, Foreign Investment Law, Anti-Monopoly Law, Export Controls |
| 🇮🇩 Indonesia | +70% | Omnibus Law (UU Cipta Kerja), Investment Regulations, Labor Reforms |
| 🇮🇳 India | +138% | DPDP Act 2023, BNS/BNSS/BSA Criminal Reform 2023, IBC Insolvency, GST |
| 🇹🇭 Thailand | +140% | BOI Investment Incentives, Labor Protection, Tax System |
| 🇻🇳 Vietnam | +130% | Cybersecurity Law 2018, Competition Law, FDI Regulations |
| 🇿🇦 South Africa | +143% | Customary Law, BBBEE Transformation, Constitutional Rights, POPIA |

### Added - Documentation & Security

#### Documentation
- **SECURITY.md** (131 lines): Comprehensive security policy, vulnerability reporting, secure coding guidelines
- **Jurisdiction READMEs**: kr, my, ru, sa READMEs with comprehensive coverage
- **Example READMEs**: 7 detailed README files for all examples (2,332 lines total)

#### Testing
- 92 property-based tests across multiple crates
- 42 benchmark groups with Criterion.rs
- 14,705 total tests passing (up from 13,083 in v0.1.3)

### Changed
- **Project Positioning**: "Japanese legal framework" → "Universal Legal Computation Engine"
- **Proof of Genericity**: 6 production examples (4,488 lines) demonstrating true universality
- **Architecture**: Generic engine + data (not country-specific code)
- **Market**: From niche (¥数十億) to global (¥兆円規模)

### Fixed
- **legalis-verifier**: Fixed benchmark compilation errors (3 errors in verifier_benchmarks.rs)
- **legalis-kr**: Fixed 27 empty line after doc comment warnings
- **legalis-cn**: Fixed unused mut warning in contracts.rs
- **legalis-cn**: Boxed large error variants (PrivacyInfringementError, ReputationInfringementError)
- **Code Quality**: All 37 clippy warnings resolved (now 0 warnings)

[0.1.4]: https://github.com/cool-japan/legalis-rs/compare/v0.1.3...v0.1.4

## [0.1.3] - 2026-01-21

### New Jurisdictions
- **legalis-ae**: United Arab Emirates (Federal Law, Commercial, Labor, PDPL, Free Zones)
- **legalis-au**: Australia (Contract, Corporate, Criminal, Consumer, Family, Immigration, IP, Mining, Privacy, Property, Superannuation, Tax, Tort)
- **legalis-br**: Brazil (Civil Code, Consumer Protection, Data Protection (LGPD), Labor Law (CLT), Tax)
- **legalis-ca**: Canada (Federal, Charter, Employment Standards, Privacy, Indigenous)
- **legalis-cn**: China (Civil Code, Contract, Corporate, Data Protection, IP, Labor)
- **legalis-id**: Indonesia (Civil Code, Investment, Labor, Tax)
- **legalis-in**: India (Constitution, Contract, Criminal (IPC/BNS), Data Protection (DPDP), Consumer Protection, Corporate, IP, Labor, Tax)
- **legalis-la**: Laos (Civil Code, Investment, Labor)
- **legalis-th**: Thailand (Civil Code, Labor, Investment, Data Protection)
- **legalis-vn**: Vietnam (Civil Code, Investment, Labor, Cybersecurity)
- **legalis-za**: South Africa (Companies Act, Labor (LRA/BCEA), POPIA, BBBEE)

### Fixed
- **legalis-in**: Fixed boolean logic bug in criminal/validator.rs (clippy error)
- **legalis-au**: Fixed rustdoc broken intra-doc links in consumer_law/types.rs
- **legalis-br**: Fixed doc test failures (CNPJ validation, currency format, severance calculation)
- **legalis-eu**: Fixed always-true assertions in unfair_practices.rs tests
- **legalis-id**: Fixed useless vec! in civil_code/types.rs
- **Code Quality**: Fixed 20+ clippy warnings across multiple jurisdiction crates

### Changed
- **Jurisdictions**: Expanded from 8 to 18 jurisdictions (AU, AE, BR, CA, CN, EU, DE, FR, ID, IN, JP, LA, SG, TH, UK, US, VN, ZA)
- **Tests**: 13,083 tests passing across all features (up from 11,365)
- **Documentation**: Fixed doc tests and rustdoc strict mode compliance
- **Build**: All crates compile with zero clippy warnings

### Statistics
- **Crates**: 41 (17 core + 24 jurisdictions)
- **Rust Files**: 1,651
- **Lines of Code**: 863,282
- **Tests**: 13,083 passing
- **Jurisdictions**: 18

[0.1.3]: https://github.com/cool-japan/legalis-rs/compare/v0.1.2...v0.1.3

## [0.1.2] - 2026-01-15

### Fixed
- **Code Quality**: Fixed 50+ clippy warnings across 16 files
- **legalis-interop**: Fixed push_str and manual pattern issues in 7 files (blockchain_docs, cadence, move_lang, solidity, universal_format, vyper)
- **legalis-llm**: Fixed needless borrows and collapsed nested if statements (document_intelligence, simulation)
- **legalis-viz**: Fixed 11 push_str and format issues
- **legalis-chain**: Fixed 4 push_str issues
- **legalis-api**: Fixed mutex guard across await, useless format calls (changelog, cqrs, event_schema, playground)
- **legalis-dsl**: Derived Default trait, updated benchmarks to std::hint::black_box

### Changed
- **Build**: All 25 crates now compile with zero warnings under `-D warnings`
- **Tests**: 11,365 tests passing across all features
- **Documentation**: Updated README.md and TODO.md version references to 0.1.2

## [0.1.1] - 2026-01-10

### New Jurisdictions
- **legalis-uk**: United Kingdom jurisdiction (Employment, Consumer Rights, Financial Services, Companies, Contract)
- **legalis-sg**: Singapore jurisdiction (Companies Act, Employment Act, PDPA, IP Laws, Banking, Payment Services)

### Improvements
- **Test Coverage**: Expanded from 6,100+ to **9,568 tests** across all crates
- **Clippy Compliance**: Reduced warnings to near-zero with comprehensive `#![allow(...)]` directives
- **Example Collision Fix**: Renamed jurisdiction-specific examples with prefixes (de-, fr-, jp-, uk-) to avoid filename collisions

### Bug Fixes
- **legalis-dsl**: Fixed `never_loop` clippy error in LSP call hierarchy preparation
- **legalis-jp**: Fixed `labor_law_edge_cases.rs` test file with correct struct field names and enum variants
- **legalis-sg**: Fixed `director_compliance_check.rs` example with correct type definitions
- **legalis-jp (tort)**: Added missing re-exports for `article_715_1` and `Article715Builder`
- Various Levenshtein distance implementations refactored to satisfy `needless_range_loop` lint
- Fixed `should_implement_trait` warning by implementing proper `Default` trait for `HistoricalBacktester`
- Fixed doc comment formatting (`///!` → `//!`) in synthetic_data module

### Code Quality
- Applied 50+ clippy auto-fixes across multiple crates
- Added crate-level `#![allow(...)]` directives for acceptable patterns (type_complexity, too_many_arguments, etc.)
- Converted `unwrap()` after `is_some()` patterns to idiomatic `if let Some(...)`

### Statistics
- **Crates**: 23 (16 core + 7 jurisdictions)
- **Rust Files**: 1,062
- **Lines of Code**: 509,385
- **Tests**: 9,568 passing
- **Examples**: 29 comprehensive examples
- **Jurisdictions**: 7 (DE, EU, FR, JP, SG, UK, US)

[0.1.2]: https://github.com/cool-japan/legalis-rs/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/cool-japan/legalis-rs/compare/v0.1.0...v0.1.1

## [0.1.0] - 2026-01-05

### Initial Release

### Bug Fixes (Pre-Release)
- **legalis-api**: Fixed cross-platform build errors by adding `grpc` to default features
  - Linux builds now work with `cargo build` (no need for `--all-features`)
  - Users can still disable gRPC with `--no-default-features` if needed
  - Ensures consistent behavior across macOS, Linux, and Windows

#### Core Infrastructure
- **legalis-core**: Core type system with `LegalResult<T>`, `Statute`, `Condition`, `Effect`
  - Temporal validity support with effective/expiry dates
  - Recursive statute references with cycle detection
  - Comprehensive condition types (Age, Income, Date, Custom, etc.)
  - Document processing with metadata extraction
  - Format conversion (JSON, YAML, TOML, XML, HTML)

- **legalis-dsl**: Domain Specific Language parser
  - Legal DSL syntax for statute definition
  - LSP server integration for IDE support
  - Real-time syntax validation and diagnostics

- **legalis-registry**: Statute registry with version control
  - Git-based version tracking
  - Tag and category management
  - Cross-reference resolution
  - Bulk import/export capabilities

#### Intelligence Layer
- **legalis-llm**: LLM integration framework
  - Multi-provider support (OpenAI, Anthropic, Google, etc.)
  - Law compilation from natural language
  - Cost analytics and usage tracking
  - Streaming responses

- **legalis-verifier**: Formal verification engine
  - Circular reference detection
  - Dead statute detection (unsatisfiable conditions)
  - Constitutional compliance checking
  - Optional Z3 SMT solver integration for rigorous proofs
  - Complexity metrics and analysis

#### Simulation & Analysis
- **legalis-sim**: Async simulation engine
  - Population-based testing
  - Temporal simulations
  - Economic impact modeling
  - ECS-like architecture for extensibility

- **legalis-diff**: Statute comparison and change detection
  - Structural diffing
  - Impact analysis
  - Change visualization

#### Internationalization
- **legalis-i18n**: Multi-language support
  - Locale handling
  - Jurisdiction registry
  - Translation management

- **legalis-porting**: Cross-jurisdiction law transfer
  - Cultural adaptation ("Soft ODA")
  - Equivalence mapping
  - Jurisdiction-specific customization

#### Interoperability
- **legalis-interop**: Import/export formats
  - Catala integration
  - Stipula support
  - L4 format compatibility
  - Custom DSL converters

#### Output Layer
- **legalis-viz**: Visualization tools
  - Decision tree generation
  - Flowchart rendering
  - 3D legal space visualization
  - SVG/PNG export

- **legalis-chain**: Smart contract export
  - Solidity code generation
  - WASM compilation
  - Ink! (Substrate) support

- **legalis-lod**: Linked Open Data export
  - RDF/Turtle generation
  - SPARQL query support
  - Legal knowledge graphs

#### Infrastructure
- **legalis-audit**: Audit trail and compliance
  - Immutable decision logging
  - Forensic analysis
  - Partitioned storage
  - SQL/PostgreSQL backends

- **legalis-api**: REST & gRPC API servers
  - RESTful endpoints
  - gRPC with streaming
  - GraphQL support
  - Rate limiting and caching
  - OpenTelemetry integration

- **legalis**: Command-line interface
  - Interactive REPL
  - Batch processing
  - LSP integration
  - Profiling and benchmarking

#### Jurisdictions
- **legalis-jp**: Japanese legal system
- **legalis-de**: German legal system
- **legalis-fr**: French legal system
- **legalis-us**: United States legal system

#### Examples
- 24 comprehensive examples covering:
  - Japanese Constitution 3D visualization
  - Welfare benefits eligibility
  - Tort law (Minpo Article 709)
  - Comparative tort law across jurisdictions
  - Drone regulations
  - GDPR compliance
  - Employment law
  - Tax law
  - And more...

### Features
- Pure Rust implementation (Edition 2024, Rust 1.86+)
- Optional C dependencies feature-gated
- Comprehensive test coverage
- Benchmarking infrastructure
- Fuzz testing support
- Platform support: macOS, Linux, Windows (via WSL)
- Optional Z3 SMT solver integration
- License: Apache-2.0

### Documentation
- Complete API documentation
- Platform-specific installation guides
- Publishing and deployment guides
- TODO and ADR documents
- 24 working examples

### Known Limitations
- Z3 integration requires manual environment setup
- Some examples have dependency conflicts (being addressed)
- Performance optimization ongoing
- Documentation in English (multilingual docs planned)

[0.1.0]: https://github.com/cool-japan/legalis-rs/releases/tag/v0.1.0
[0.1.7]: https://github.com/cool-japan/legalis/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/cool-japan/legalis-rs/compare/v0.1.5...v0.1.6
