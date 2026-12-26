# legalis-lod

Linked Open Data (RDF/TTL/JSON-LD) export for Legalis-RS.

## Overview

`legalis-lod` enables exporting legal statutes to semantic web formats, making them compatible with Linked Open Data ecosystems and enabling machine-readable legal knowledge graphs.

## Features

- **RDF formats**: Turtle, N-Triples, RDF/XML, JSON-LD and TriG, written and read (`rdf_io`); a document that would expand to far more than its size is refused
- **Whole statutes**: preconditions, exceptions and effects are exported as they are nested
- **SPARQL**: query and update builders that escape every value, and an in-memory SPARQL 1.1 query engine (`query`; no `SERVICE`) with limits on the work, the memory and the answer of a query
- **Streams**: SPARQL queries over the sliding, tumbling or session windows of a stream of statements, and joins of two streams (`streaming_sparql`)
- **Standard vocabularies**: ELI, Dublin Core, FaBiO, LKIF-Core, LegalRuleML, Akoma Ntoso, SKOS
- **Geometry**: GeoSPARQL terms, computed spatial relations, and GeoJSON of every geometry type (`map_exploration`)
- **Text**: relations and ontology terms read with lexical patterns (`relation_extraction`, `ontology_learning`); they do no grammatical analysis
- **Compliance**: triples judged against recorded violations and retention periods; what cannot be told is counted as undetermined (`compliance`)
- **Alignment**: entities of different modalities matched by their labels (`multimodal_alignment`)
- **Embeddings**: TransE, DistMult and ComplEx, trained from a seed, for link prediction; approximate nearest neighbours in a multi-layer HNSW index (`similarity`)
- **Dead links**: malformed ones by their text; asking the servers needs the feature `link-check` (`linked_data::LinkValidator`)
- **Access control**: roles, and policies that grant or deny permissions for the resources of an anchored pattern (`rbac`); changes that are published only after every assigned approver, none of them the submitter, has approved (`governance`)
- **Credentials**: verifiable credentials and presentations signed with legalis-crypto and checked against keys you trust, with disclosure of single claims; presentations that answer the challenge of one verifier; W3C Data Integrity proofs (`eddsa-rdfc-2022`) for exchange with other systems
- **Reasoning**: the rules of OWL 2 RL to their fixpoint with explanations and contradictions, and the jurisdiction and validity of statutes
- **Operation**: verified full and incremental backups, and deployment of a graph service to a Kubernetes cluster
- **Content addressing**: graphs stored under content identifiers (CIDv1) and checked when a store is imported and down to every triple, exported as DAG-JSON, DAG-CBOR and CAR archives
- **Provenance**: Merkle proofs, time stamps and hash-linked chains of anchors, checked against what a blockchain records

## Cargo Features

| Feature | Adds |
|---------|------|
| `x509` | Credential proofs with X.509 certificates, checked against trust anchors you configure |
| `ethereum` | Recording digests on an Ethereum chain, directly or through a contract, and checking anchors, time stamps and provenance chains against a node |
| `ipfs` | Publishing RDF documents to an IPFS node and reading them back verified |
| `did-web` | Fetching the documents of `did:web` identifiers from hosts you allow |
| `ldn` | Linked Data Notifications: finding the inbox of a resource, delivering notifications and reading an inbox, on hosts you allow; no receiving server |
| `link-check` | Asking the servers whether links are dead, on hosts you allow |
| `kubernetes` | Deploying and scaling graph services on a Kubernetes cluster |
| `backup-s3`, `backup-azure`, `backup-gcs` | Backups in S3, Azure Blob Storage or Google Cloud Storage; those in a directory need no feature |

All are off by default.

## What the Caller Supplies

Some modules need something this crate does not contain. Without it they return an error (`LodError::is_not_configured`):

- recognition of text in images: the program Tesseract with the data of your languages (`image_rdf::tesseract::TesseractExtractor`), or an `image_rdf::ElementExtractor` of yours, which can also recognise tables, signatures and seals
- a language model for entity linking: a program that answers JSON (`entity_linking::CommandDisambiguator`) or an `EntityDisambiguator` of yours
- the endpoint of an Ethereum node, and the key of an account to record something (`ethereum_anchor::EthereumLedgerConfig`, feature `ethereum`); for other blockchains, what they record (`blockchain::RecordedRoot`)

- the API server, credentials and namespace of a Kubernetes cluster, and a container image that serves a graph (`kubernetes::KubernetesSettings`, feature `kubernetes`); this crate contains no such server
- the place of the backups (`enterprise_deployment::BackupConfig`)

Verifiable credentials have two kinds of proofs. Those of `credential_proof` use a format of this crate and any signature of legalis-crypto, the post-quantum ones included. Those of `data_integrity` follow the W3C cryptosuite `eddsa-rdfc-2022`, which has Ed25519 only.

## Supported Formats

| Format | Extension | Use Case |
|--------|-----------|----------|
| Turtle | `.ttl` | Human-readable RDF |
| N-Triples | `.nt` | Line-based processing |
| RDF/XML | `.rdf` | XML-based exchange |
| JSON-LD | `.jsonld` | Web APIs, JavaScript |
| TriG | `.trig` | Named graphs |

## Usage

```rust
use legalis_core::{Effect, EffectType, Statute};
use legalis_lod::{LodExporter, Namespaces, RdfFormat};

let statute = Statute::new(
    "adult-rights",
    "Adult Rights",
    Effect::new(EffectType::Grant, "Full legal capacity"),
)
.with_jurisdiction("US");

// Turtle, with a base URI of your own
let namespaces = Namespaces::with_base("https://example.org/laws/");
let exporter = LodExporter::with_namespaces(RdfFormat::Turtle, namespaces);
let turtle = exporter.export(&statute)?;
assert!(turtle.contains("Adult Rights"));

// JSON-LD for web APIs
let jsonld = LodExporter::new(RdfFormat::JsonLd).export(&statute)?;
# assert!(jsonld.contains("Adult Rights"));
# Ok::<(), legalis_lod::LodError>(())
```

Querying what was exported:

```rust
use legalis_core::{Effect, EffectType, Statute};
use legalis_lod::query::{Dataset, QueryResults};
use legalis_lod::{LodExporter, Namespaces, RdfFormat, rdf_io};

let effect = Effect::new(EffectType::Grant, "Full legal capacity");
let statute = Statute::new("adult-rights", "Adult Rights", effect);
let text = LodExporter::new(RdfFormat::NTriples).export(&statute)?;
let triples = rdf_io::parse(RdfFormat::NTriples, &text, None)?;
let data = Dataset::from_triples(&triples, &Namespaces::default())?;
let answer = data.query("ASK { ?statute eli:title ?title }")?;
assert_eq!(answer, QueryResults::Boolean(true));
# Ok::<(), legalis_lod::LodError>(())
```

## Vocabularies

| Prefix | Namespace | Description |
|--------|-----------|-------------|
| `eli` | European Legislation Identifier | Legal resource metadata |
| `dcterms` | Dublin Core Terms | General metadata |
| `frbr` | FRBR | Work/Expression/Manifestation |
| `skos` | SKOS | Concept schemes |

## CLI Integration

```bash
# Export to Turtle
legalis lod --input law.legalis --rdf-format turtle

# With a base URI of your own, into a file
legalis lod --input law.legalis --base-uri https://example.org/ --output law.ttl
```

## License

Apache-2.0
