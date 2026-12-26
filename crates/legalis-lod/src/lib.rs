#![allow(clippy::type_complexity)]
#![allow(clippy::inherent_to_string)]
#![allow(clippy::needless_range_loop)]
#![allow(clippy::collapsible_match)]
#![allow(clippy::vec_init_then_push)]
#![allow(clippy::field_reassign_with_default)]

//! Legalis-LOD: Linked Open Data (RDF/TTL) export for Legalis-RS.
//!
//! This crate provides comprehensive RDF export and Linked Data functionality for legal statutes.
//!
//! ## RDF Formats Supported
//! - Turtle (TTL) - Human-readable RDF format
//! - N-Triples (NT) - Line-based RDF format
//! - RDF/XML - XML serialization of RDF
//! - JSON-LD - JSON-based RDF format
//! - TriG - Named graph format
//!
//! ## Ontologies and Vocabularies
//! - ELI (European Legislation Identifier)
//! - FaBiO (FRBR-aligned Bibliographic Ontology)
//! - LKIF-Core (Legal Knowledge Interchange Format)
//! - LegalRuleML (OASIS standard for legal rules)
//! - Akoma Ntoso (Legal document markup)
//! - FRBR (Functional Requirements for Bibliographic Records)
//! - Dublin Core (dc, dcterms)
//! - SKOS (Simple Knowledge Organization System)
//! - VOID (Vocabulary of Interlinked Datasets)
//! - PROV-O (Provenance Ontology)
//! - Custom Legalis ontology
//!
//! ## Linked Data Features
//! - Cool URIs for legal resources (ELI-style, hierarchical, flat patterns)
//! - URI dereferencing with content negotiation
//! - owl:sameAs linking for entity resolution
//! - rdfs:seeAlso for related resources
//! - Finding dead links ([`linked_data::LinkValidator`]), by asking the
//!   servers with the feature `link-check`
//! - Integration with EUR-Lex, legislation.gov.uk, Wikidata, DBpedia
//!
//! ## Additional Features
//! - SHACL and ShEx shapes for the exported statutes
//! - SPARQL query generation, and an engine that runs queries in memory ([`query`])
//! - Reading and writing of all formats ([`rdf_io`])
//! - Signed verifiable credentials ([`credential_proof`]), and those with W3C
//!   Data Integrity proofs ([`data_integrity`])
//! - OWL 2 RL reasoning and conclusions about statutes ([`reasoning`])
//! - Backups ([`backup`]) and deployment to a cluster ([`enterprise_deployment`])
//! - Content-addressed storage with DAG-JSON, DAG-CBOR and CAR export ([`content_addressed`])
//! - Anchors, time stamps and provenance chains ([`blockchain`]), recorded on an
//!   Ethereum chain with the feature `ethereum`
//! - SPARQL queries over the windows of a stream ([`streaming_sparql`])
//! - Linked Data Notifications ([`ldn`]), delivered and read with the feature `ldn`
//! - Streaming serialization for large datasets
//! - Export caching
//! - RDFa output for HTML embedding
//! - Provenance tracking (PROV-O)
//! - License metadata (Creative Commons, etc.)
//!
//! See EXAMPLES.md for detailed usage examples.

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeExamples;

#[cfg(test)]
mod auto_traits;
#[cfg(test)]
mod builder_tests;
#[cfg(feature = "x509")]
pub mod certificate_proof;
pub mod credential_proof;
pub mod crypto_contexts;
pub mod data_integrity;
pub mod did_document;
#[cfg(feature = "did-web")]
pub mod did_web;
mod error;
#[cfg(feature = "ethereum")]
pub mod ethereum_anchor;
mod functions;
#[cfg(test)]
mod hostile_id_tests;
#[cfg(feature = "ipfs")]
pub mod ipfs;
mod kge;
mod labels;
mod trait_impls;
mod types;

pub use types::*;

pub mod audit_log;
pub mod av_annotation;
pub mod backup;
pub mod bitemporal;
pub mod blockchain;
pub mod cache;
pub mod competency_questions;
pub mod compliance;
pub mod content_addressed;
pub mod continuous_query;
pub mod crossmodal_reasoning;
pub mod crowdsourced_evolution;
pub mod dcat;
pub mod did;
pub mod document_layout;
pub mod embeddings;
pub mod enterprise_deployment;
pub mod entity_linking;
pub mod external;
pub mod fusion;
pub mod geometry;
pub mod geosparql;
pub mod governance;
pub mod image_rdf;
pub mod ipld;
pub mod ipld_block;
pub mod iri;
pub mod jurisdiction_queries;
pub mod kg_completion;
pub mod knowledge_graph;
#[cfg(feature = "kubernetes")]
pub mod kubernetes;
pub mod ldn;
#[cfg(feature = "ldn")]
pub mod ldn_client;
#[cfg(feature = "link-check")]
pub mod link_check;
pub mod link_prediction;
pub mod linked_data;
pub mod map_exploration;
pub mod multimodal_alignment;
pub mod neural_symbolic;
pub mod ontology;
pub mod ontology_alignment;
pub mod ontology_learning;
pub mod ontology_metrics;
pub mod ontology_versioning;
mod program;
pub mod quality;
pub mod query;
pub mod rbac;
pub mod rdf_io;
pub mod rdfa;
pub mod rdfstar;
pub mod realtime;
pub mod reasoning;
pub mod relation_extraction;
#[cfg(any(feature = "ldn", feature = "link-check"))]
mod remote_hosts;
mod sentences;
pub mod shacl;
pub mod shex;
pub mod similarity;
pub mod sparql;
pub mod sparqlstar;
pub mod spatial_reasoning;
pub mod statute_rdf;
pub mod store;
pub mod streaming;
pub mod streaming_sparql;
pub mod temporal_consistency;
pub mod temporal_rdf;
pub mod time_aware_queries;
pub mod validation;
pub mod verifiable;
pub mod versioning;
pub mod void_desc;
