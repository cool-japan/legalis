//! Pins the auto traits of the public storage and key types, so that a change
//! of internals (worker threads, new key types) cannot silently drop one.

use std::panic::{RefUnwindSafe, UnwindSafe};

fn send_sync<T: Send + Sync>() {}
fn unwind_safe<T: UnwindSafe + RefUnwindSafe>() {}

#[test]
fn public_types_keep_their_auto_traits() {
    use legalis_audit::*;
    send_sync::<AuditTrail>();
    send_sync::<AuditError>();
    send_sync::<storage::sqlite::SqliteStorage>();
    #[cfg(feature = "postgres")]
    send_sync::<storage::postgres::PostgresStorage>();
    send_sync::<storage::jsonl::JsonlStorage>();
    send_sync::<storage::memory::MemoryStorage>();
    send_sync::<encryption::EncryptionKey>();
    send_sync::<encryption::BatchEncryptor>();
    send_sync::<storage::encrypted::EncryptedStorage>();
    send_sync::<AuditRecord>();

    unwind_safe::<storage::jsonl::JsonlStorage>();
    unwind_safe::<storage::memory::MemoryStorage>();
    unwind_safe::<encryption::EncryptionKey>();
    unwind_safe::<encryption::BatchEncryptor>();
    unwind_safe::<storage::encrypted::EncryptedStorage>();
    unwind_safe::<AuditRecord>();

    // Types whose private fields changed in 0.1.7.
    send_sync::<privacy::zkp::ZkProofGenerator>();
    send_sync::<privacy::zkp::ZkProofVerifier>();
    send_sync::<archival::ArchiveManager>();
    unwind_safe::<privacy::zkp::ZkProofGenerator>();
    unwind_safe::<privacy::zkp::ZkProofVerifier>();
    unwind_safe::<archival::ArchiveManager>();
    send_sync::<distributed::consensus::ConsensusManager>();
    send_sync::<integrity::multiparty::MultiPartyVerifier>();
    send_sync::<integrity::timestamp::SimpleTimestampAuthority>();
    unwind_safe::<distributed::consensus::ConsensusManager>();
    unwind_safe::<integrity::multiparty::MultiPartyVerifier>();
    unwind_safe::<integrity::timestamp::SimpleTimestampAuthority>();
    send_sync::<ml_anomaly::MLAnomalyDetector>();
    unwind_safe::<ml_anomaly::MLAnomalyDetector>();
    send_sync::<regulatory_automation::SubmissionApi>();
    unwind_safe::<regulatory_automation::SubmissionApi>();
    // Slice-05 types (0.1.7 changed their internals).
    send_sync::<integrity::sealed::SealedLog>();
    send_sync::<integrity::sealed::SealManager>();
    send_sync::<integrity::sealed::SealVerificationReport>();
    unwind_safe::<integrity::sealed::SealedLog>();
    unwind_safe::<integrity::sealed::SealManager>();
    unwind_safe::<integrity::sealed::SealVerificationReport>();
    send_sync::<forensic::ForensicExporter>();
    send_sync::<forensic::CourtAdmissiblePackage>();
    unwind_safe::<forensic::ForensicExporter>();
    unwind_safe::<forensic::CourtAdmissiblePackage>();
    send_sync::<privacy::homomorphic::HomomorphicKeyPair>();
    send_sync::<privacy::homomorphic::PublicKey>();
    send_sync::<privacy::homomorphic::PrivateKey>();
    send_sync::<privacy::homomorphic::Ciphertext>();
    send_sync::<privacy::homomorphic::HomomorphicAggregator>();
    send_sync::<privacy::homomorphic::EncryptedAggregation>();
    unwind_safe::<privacy::homomorphic::HomomorphicKeyPair>();
    unwind_safe::<privacy::homomorphic::PublicKey>();
    unwind_safe::<privacy::homomorphic::PrivateKey>();
    unwind_safe::<privacy::homomorphic::Ciphertext>();
    unwind_safe::<privacy::homomorphic::HomomorphicAggregator>();
    unwind_safe::<privacy::homomorphic::EncryptedAggregation>();
    send_sync::<async_batch::AsyncBatchWriter>();
    send_sync::<distributed::DistributedAuditManager>();
    // AsyncBatchWriter (tokio RwLock) and DistributedAuditManager
    // (dyn AuditStorage) were not unwind-safe in 0.1.6 either.
    #[cfg(feature = "net")]
    {
        send_sync::<regulatory_automation::submission_api::HttpSubmissionTransport>();
        unwind_safe::<regulatory_automation::submission_api::HttpSubmissionTransport>();
    }
    // Slice-06 types (0.1.7 changed their internals).
    send_sync::<custody::CustodyRecord>();
    send_sync::<custody::CustodyChain>();
    send_sync::<custody::CustodyManager>();
    send_sync::<integrity::witness::SimpleWitnessSigner>();
    send_sync::<integrity::witness::WitnessRegistry>();
    send_sync::<integrity::witness::WitnessKeys>();
    send_sync::<privacy::selective_disclosure::SelectiveDisclosure>();
    send_sync::<storage::partition_tolerant::PartitionTolerantStorage>();
    send_sync::<storage::s3::S3Storage>();
    send_sync::<datadog::DatadogExporter>();
    send_sync::<elasticsearch::ElasticsearchExporter>();
    unwind_safe::<custody::CustodyRecord>();
    unwind_safe::<custody::CustodyChain>();
    unwind_safe::<custody::CustodyManager>();
    unwind_safe::<integrity::witness::SimpleWitnessSigner>();
    unwind_safe::<integrity::witness::WitnessRegistry>();
    unwind_safe::<integrity::witness::WitnessKeys>();
    unwind_safe::<privacy::selective_disclosure::SelectiveDisclosure>();
    unwind_safe::<storage::partition_tolerant::PartitionTolerantStorage>();
    unwind_safe::<storage::s3::S3Storage>();
    unwind_safe::<datadog::DatadogExporter>();
    unwind_safe::<elasticsearch::ElasticsearchExporter>();
    #[cfg(feature = "net")]
    {
        send_sync::<elasticsearch::ElasticsearchClient>();
        unwind_safe::<elasticsearch::ElasticsearchClient>();
    }
}

// Slice-07 types, pinned as they were in 0.1.6.
#[test]
fn integration_types_keep_their_auto_traits() {
    use legalis_audit::*;
    send_sync::<distributed::sync::SyncManager>();
    send_sync::<realtime_alert::AlertManager>();
    send_sync::<siem::SyslogSender>();
    send_sync::<storage::tiered::TieredStorage>();
    send_sync::<storage::append_only::AppendOnlyStorage>();
    send_sync::<webhook::WebhookNotifier>();
    send_sync::<jira::JiraExporter>();
    send_sync::<newrelic::NewRelicExporter>();
    send_sync::<servicenow::ServiceNowExporter>();
    send_sync::<splunk::SplunkExporter>();
    // SyncManager (dyn AuditStorage) was not unwind-safe in 0.1.6.
    unwind_safe::<realtime_alert::AlertManager>();
    unwind_safe::<siem::SyslogSender>();
    unwind_safe::<storage::tiered::TieredStorage>();
    unwind_safe::<storage::append_only::AppendOnlyStorage>();
    unwind_safe::<webhook::WebhookNotifier>();
    unwind_safe::<jira::JiraExporter>();
    unwind_safe::<newrelic::NewRelicExporter>();
    unwind_safe::<servicenow::ServiceNowExporter>();
    unwind_safe::<splunk::SplunkExporter>();
}

#[test]
fn hardened_engines_keep_their_auto_traits() {
    use legalis_audit::*;
    send_sync::<autonomous::AutonomousComplianceEngine>();
    send_sync::<incident_response::IncidentResponder>();
    send_sync::<watchdog::Watchdog>();
    send_sync::<dashboard::LiveDashboard>();
    send_sync::<regulatory_automation::multi_regulation::MultiRegulationTracker>();
    send_sync::<privacy::DifferentialPrivacy>();
    send_sync::<privacy::DpSession>();
    send_sync::<integrity::forest::MerkleForest>();
    unwind_safe::<autonomous::AutonomousComplianceEngine>();
    unwind_safe::<incident_response::IncidentResponder>();
    unwind_safe::<watchdog::Watchdog>();
    unwind_safe::<dashboard::LiveDashboard>();
    unwind_safe::<regulatory_automation::multi_regulation::MultiRegulationTracker>();
    unwind_safe::<privacy::DifferentialPrivacy>();
}
