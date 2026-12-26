//! The auto traits that public types of 0.1.6 had there: losing one would
//! break callers in a patch release.

use std::panic::{RefUnwindSafe, UnwindSafe};

fn all<T: Send + Sync + Unpin + UnwindSafe + RefUnwindSafe>() {}

fn threads<T: Send + Sync + Unpin>() {}

#[test]
fn types_keep_their_auto_traits() {
    all::<crate::LodExporter>();
    all::<crate::LodError>();
    all::<crate::Namespaces>();
    all::<crate::RdfValue>();
    all::<crate::blockchain::AnchorContract>();
    all::<crate::blockchain::BlockchainAnchor>();
    all::<crate::blockchain::MerkleProof>();
    all::<crate::blockchain::ProvenanceChain>();
    all::<crate::blockchain::TimestampProof>();
    all::<crate::competency_questions::CompetencyQuestionTester>();
    all::<crate::content_addressed::CaExporter>();
    all::<crate::content_addressed::ContentAddressedStore>();
    all::<crate::did::DidDocument>();
    all::<crate::did::DidResolver>();
    all::<crate::embeddings::EmbeddingGenerator>();
    all::<crate::enterprise_deployment::Backup>();
    all::<crate::enterprise_deployment::BackupConfig>();
    all::<crate::enterprise_deployment::DeploymentManager>();
    all::<crate::entity_linking::EntityLinker>();
    all::<crate::entity_linking::LLMEntityLinker>();
    all::<crate::image_rdf::ImageToRdfConverter>();
    all::<crate::ipld::IpldStore>();
    all::<crate::cache::QueryCache<String>>();
    all::<crate::credential_proof::CredentialTrust>();
    all::<crate::link_prediction::EmbeddingLinkPredictor>();
    all::<crate::realtime::UpdatePublisher>();
    all::<crate::rdfa::RdfaExporter>();
    all::<crate::shacl::ShaclShapeGenerator>();
    all::<crate::shex::ShexSchemaGenerator>();
    all::<crate::similarity::HNSWIndex>();
    all::<crate::similarity::LSHIndex>();
    all::<crate::sparql::NamedGraphManager>();
    all::<crate::sparql::SparqlQueryBuilder>();
    all::<crate::sparql::SparqlUpdate>();
    all::<crate::spatial_reasoning::SpatialReasoner>();
    all::<crate::store::TripleStore>();
    all::<crate::ldn::NotificationInbox>();
    all::<crate::ldn::NotificationSender>();
    all::<crate::streaming_sparql::StreamJoin>();
    all::<crate::streaming_sparql::StreamingSparqlProcessor>();
    all::<crate::verifiable::CredentialRegistry>();
    all::<crate::verifiable::VerifiableCredential>();
    all::<crate::verifiable::VerifiablePresentation>();
    // These hold closures without a bound on unwinding, now as then.
    threads::<crate::realtime::IncrementalMaterializer>();
    threads::<crate::realtime::RealtimeGraphManager>();
    all::<crate::continuous_query::ContinuousQuery>();
    all::<crate::continuous_query::ContinuousQueryManager>();
    all::<crate::linked_data::LinkValidator>();
    all::<crate::rbac::RbacManager>();
    all::<crate::sparqlstar::SparqlStarExecutor>();
    all::<crate::compliance::ComplianceManager>();
    all::<crate::crossmodal_reasoning::CrossModalReasoner>();
    all::<crate::entity_linking::CommandDisambiguator>();
    all::<crate::multimodal_alignment::MultiModalAligner>();
    all::<crate::neural_symbolic::NeuralLinkPredictor>();
    all::<crate::neural_symbolic::KnowledgeGraphCompletion>();
    all::<crate::ontology_learning::PatternBasedLearner>();
    all::<crate::relation_extraction::PatternBasedExtractor>();
}
