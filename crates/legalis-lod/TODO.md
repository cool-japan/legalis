# legalis-lod TODO

## Status Summary

The version is that of the workspace (0.1.7). The headings below name roadmap
steps, not releases. An open box means that the code exists but does less than
the item says; the note after it says what is missing.

---

## Completed

- [x] RDF serialization with multiple formats (Turtle, N-Triples, RDF/XML, JSON-LD)
- [x] ELI vocabulary support
- [x] Dublin Core metadata
- [x] Custom Legalis ontology
- [x] Namespace management

## Formats

- [x] Add SPARQL query generation for exported data
- [x] Implement streaming serialization for large datasets
- [x] Add RDFa output for HTML embedding
- [x] Support TriG format for named graphs

## Ontologies

### Standard Vocabularies
- [x] Add FRBR-aligned Bibliographic Ontology (FaBiO)
- [x] Implement LKIF-Core (Legal Knowledge Interchange Format)
- [x] Add LegalRuleML ontology mapping
- [x] Support Akoma Ntoso ontology
- [x] Add SKOS for concept hierarchies

### Custom Extensions
- [x] Create Legalis ontology specification document
- [x] Add condition/effect relationship properties
- [x] Define discretion zone modeling
- [x] Create simulation result vocabulary

## Linked Data

- [x] Add URI dereferencing support
- [x] Implement content negotiation
- [x] Create VOID dataset descriptions
- [x] Add provenance tracking (PROV-O)
- [x] Implement license metadata (CC, etc.)
- [x] Add Cool URIs for legal resources
- [x] Add owl:sameAs linking for entity resolution
- [x] Add rdfs:seeAlso for related resources

## Integration

### SPARQL Endpoints
- [x] Add SPARQL endpoint framework
- [x] Implement federated query support
- [x] Create SPARQL CONSTRUCT templates
- [x] Add graph store protocol support
- [x] Add named graph management

### External Services
- [x] Integration with EUR-Lex (acts are linked by their CELEX number)
- [x] Integration with legislation.gov.uk
- [x] Support for Wikidata linking
- [x] Add DBpedia concept mapping

## Validation

- [x] Add SHACL shape generation
- [x] Implement ShEx schema generation
- [x] Create RDF validation reports
- [x] Add ontology consistency checking

## Performance

- [x] Optimize large statute serialization
- [x] Add batch export support
- [x] Implement incremental graph updates
- [x] Create export caching

## Testing

- [x] Add RDF validation tests
- [x] Create round-trip conversion tests
- [x] Test all output formats
- [x] Benchmark serialization performance

## Roadmap for 0.1.0 Series

### Ontology Extensions (v0.1.1)
- [x] Add FRBR-aligned Bibliographic Ontology (FaBiO)
- [x] Add LKIF-Core (Legal Knowledge Interchange Format)
- [x] Add LegalRuleML ontology mapping
- [x] Add Akoma Ntoso ontology
- [x] Add custom ontology definition DSL

### Linked Data Features (v0.1.2)
- [x] Add URI dereferencing support
- [x] Add Cool URIs for legal resources
- [x] Add owl:sameAs linking for entity resolution
- [x] Add rdfs:seeAlso for related resources
- [x] Add link validation for dead references (the servers are asked with the feature `link-check`; whether a document has the fragment of a link is not looked at)

### SPARQL Enhancements (v0.1.3)
- [x] Add SPARQL endpoint framework
- [x] Add federated query support
- [x] Add graph store protocol (SPARQL 1.1 Update)
- [x] Add named graph management
- [x] Expand SPARQL query templates library

### External Integrations (v0.1.4)
- [x] Add EUR-Lex integration
- [x] Add legislation.gov.uk integration
- [x] Add Wikidata linking
- [x] Add DBpedia concept mapping
- [x] Add GovTrack.us integration (US legislation)

### Knowledge Graph (v0.1.5)
- [x] Add statute knowledge graph construction
- [x] Add entity relationship extraction
- [x] Add temporal knowledge graph support
- [x] Add graph reasoning (inference)
- [x] Add graph visualization export

### Validation & Quality (v0.1.7)
- [x] Add comprehensive SHACL shape library
- [x] Add ShEx schema rules
- [x] Add data quality metrics (completeness, consistency, accuracy and conformity)
- [ ] Score the timeliness of data - `QualityDimension::Timeliness` is named, but triples alone do not show it
- [x] Add completeness analysis
- [x] Add consistency checking

### Performance (v0.1.7)
- [x] Add in-memory RDF store
- [x] Add persistent triple store integration
- [x] Add query result caching
- [x] Add incremental graph updates
- [x] Add graph partitioning for large datasets

### Reasoning (v0.1.8)
- [x] Add OWL 2 RL reasoning (all rules of the profile, with contradictions)
- [x] Add rule-based inference
- [x] Add temporal reasoning (`eli:in_force` from the dates of a statute)
- [x] Add legal-specific inference rules (jurisdiction from references, containment of places)
- [x] Add explanation generation for inferences

### Export & Publishing (v0.1.9)
- [x] Add dataset publishing workflow
- [x] Add DCAT catalog generation
- [x] Add data.gov integration
- [x] Add dataset versioning
- [x] Add change notification (Linked Data Notifications; delivery and reading with the feature `ldn`)
- [ ] Add a receiver for Linked Data Notifications - `NotificationInbox` is a list in memory for a server of the caller

### Advanced SPARQL (v0.2.0)
- [x] Add SPARQL 1.1 property paths support
- [x] Add property path builder utilities (zero-or-more, one-or-more, alternative, sequence, inverse, negated)
- [x] Add DISTINCT and GROUP BY support in query builder
- [x] Add advanced query templates using property paths
- [x] Add query templates for transitive conditions
- [x] Add query templates for SKOS hierarchies

### Graph Algorithms (v0.2.0)
- [x] Add shortest path finding (BFS)
- [x] Add all paths finding with depth limit
- [x] Add degree centrality calculation
- [x] Add connected components detection
- [x] Add most connected entities ranking
- [x] Add most referenced entities ranking

## Roadmap for 0.3.0 Series (Next-Gen Features)

### Semantic Web 3.0 (v0.3.0)
- [x] Add RDF-star (reification) support
- [x] Build SPARQL-star queries, and match their triple patterns in memory
- [ ] Evaluate the filters, order and limits of a SPARQL-star query - `SparqlStarExecutor` takes patterns only
- [x] Add graph embedding generation
- [x] Create semantic similarity indexing (`HNSWIndex` with several layers, in memory only)
- [x] Add neural-symbolic reasoning integration

### Legal Knowledge Fusion (v0.3.1)
- [x] Add cross-ontology mapping
- [x] Implement entity resolution across sources
- [x] Add knowledge graph merging
- [x] Create conflict detection and resolution
- [x] Add provenance tracking for fused data

### Decentralized Legal Data (v0.3.2)
- [x] Add IPLD (InterPlanetary Linked Data) support
- [x] Implement content-addressed RDF storage, with DAG-JSON, DAG-CBOR and CAR export (archives are written, not read)
- [x] Add decentralized identifier (DID) integration
- [x] Create verifiable credentials for legal data (proof format of this crate, X.509 with the feature `x509`)
- [x] Implement the `eddsa-rdfc-2022` cryptosuite and a challenge for presentations
- [x] Resolve `did:web` identifiers (feature `did-web`)
- [ ] Check the `credentialStatus` of a credential - `data_integrity` refuses it unless the caller takes over the check
- [x] Add blockchain-anchored provenance (Ethereum chains with the feature `ethereum`)
- [ ] Add a client for Bitcoin (OpenTimestamps); until then the caller reads what it records

### Real-Time Legal Intelligence (v0.3.3)
- [x] Add streaming SPARQL processing (`streaming_sparql`: every query of the `query` engine over sliding, tumbling and session windows; each evaluation reads the whole window)
- [x] Implement continuous query evaluation (patterns for single triples)
- [x] Add real-time graph updates
- [x] Create incremental materialization
- [x] Add pub/sub for knowledge changes

### AI-Enhanced Knowledge Graphs (v0.3.4)
- [x] Add automatic relation extraction (regular expressions per sentence, active and passive voice; no grammatical analysis)
- [x] Implement knowledge graph completion
- [x] Add entity linking with LLMs (the model is supplied through `EntityDisambiguator`)
- [x] Create ontology learning from text (lexical Hearst patterns; instances are not told apart from subclasses)
- [x] Add embedding-based link prediction

### Multi-Modal Legal Knowledge (v0.3.5)
- [x] Add image-to-RDF conversion (text with the program Tesseract; tables, signatures and seals need an `ElementExtractor` of the caller)
- [x] Implement audio/video annotation
- [x] Add document layout to knowledge graph
- [x] Create multi-modal entity alignment (by the similarity of labels; no image or audio features)
- [x] Add cross-modal reasoning

### Geospatial Legal Data (v0.3.6)
- [x] Add GeoSPARQL 1.1 support
- [x] Implement jurisdiction geometry queries
- [x] Add spatial reasoning for legal zones
- [x] Create map-based knowledge exploration
- [x] Add coordinate reference system support

### Temporal Knowledge Management (v0.3.7)
- [x] Add temporal RDF (RDF-star temporal)
- [x] Implement time-aware queries
- [x] Add version history traversal
- [x] Create temporal consistency checking
- [x] Add bitemporal knowledge modeling

### Legal Ontology Engineering (v0.3.8)
- [x] Add ontology versioning with change tracking (changes are placed by the times of the snapshots)
- [x] Implement ontology alignment tools
- [x] Add competency question testing
- [x] Create ontology metrics and quality assessment
- [x] Add crowdsourced ontology evolution

### Enterprise Knowledge Infrastructure (v0.3.9)
- [x] Add enterprise knowledge graph deployment (Kubernetes, with the feature `kubernetes`)
- [x] Add backups that can be restored (`backup`)
- [x] Implement role-based access for RDF data, with policies that grant and that deny
- [x] Add audit logging for knowledge access
- [x] Create knowledge governance workflows
- [x] Add compliance reporting from knowledge graphs (`evaluate_triples`: violations and retention periods)

### Code Quality & Enhancement (v0.3.10)
- [x] Fix all clippy warnings (9 warnings resolved)
- [x] Implement Display trait for DID and CID types
- [x] Neural link prediction with trained TransE embeddings; symmetric predicates are completed by rule
- [x] Find malformed links without a request
- [x] Add symmetric predicate detection for link prediction
- [x] Replace the co-occurrence heuristic of knowledge graph completion by ranking with trained embeddings
- [x] Improve type safety with type aliases for complex types
