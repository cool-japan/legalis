use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use std::collections::HashMap as StdHashMap;

fn signing_key() -> SigningKey {
    SigningKey::generate(SignatureAlgorithm::Ed25519).expect("key")
}

/// The test image: bytes `i % 251` for `i` in `0..100_000`. Its digests
/// were computed independently with python3 hashlib.
const IMAGE_SHA256: &str = "cd2df694e424bc7968cc37f47751019e5ca0cd1bdf2e479ea537c3a1c32ee1aa";
const IMAGE_SHA1: &str = "23a1065a0f6a485119049bf2799179dd0154efbb";
const IMAGE_MD5: &str = "28cb595c158e9b74e34ae9e8da710fff";

fn image_bytes() -> Vec<u8> {
    (0..100_000u32).map(|i| (i % 251) as u8).collect()
}

/// Writes the test image to a fresh temporary file.
fn image_file() -> (String, tempfile::TempDir) {
    let dir = tempfile::Builder::new()
        .prefix("legalis-audit-image")
        .tempdir_in(std::env::temp_dir())
        .expect("temp dir");
    let path = dir.path().join("image.dd");
    std::fs::write(&path, image_bytes()).expect("write image");
    (path.to_string_lossy().into_owned(), dir)
}

fn create_test_collector() -> EvidenceCollector {
    EvidenceCollector {
        id: "COL001".to_string(),
        name: "John Doe".to_string(),
        organization: "Test Org".to_string(),
        contact: Some("john@test.org".to_string()),
    }
}

fn create_test_record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "test".to_string(),
        },
        "statute-1".to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "approved".to_string(),
            parameters: StdHashMap::new(),
        },
        None,
    )
}

#[test]
fn test_evidence_package_creation() {
    let collector = create_test_collector();
    let package = EvidencePackage::new("CASE-001".to_string(), collector);

    assert_eq!(package.case_id, "CASE-001");
    assert!(!package.sealed);
    assert!(package.verify());
}

#[test]
fn test_add_audit_record() {
    let collector = create_test_collector();
    let mut package = EvidencePackage::new("CASE-001".to_string(), collector);

    let record = create_test_record();
    package
        .add_audit_record(record, "Test evidence".to_string())
        .unwrap();

    assert_eq!(package.items.len(), 1);
    assert!(package.verify());
}

#[test]
fn test_seal_package() {
    let collector = create_test_collector();
    let mut package = EvidencePackage::new("CASE-001".to_string(), collector);

    let key = signing_key();
    package.seal_with(&key).unwrap();

    assert!(package.sealed);
    assert!(package.signature.is_some());
    assert!(package.verify());
}

#[test]
fn test_sealed_package_immutable() {
    let collector = create_test_collector();
    let mut package = EvidencePackage::new("CASE-001".to_string(), collector);

    package.seal_with(&signing_key()).unwrap();

    let record = create_test_record();
    let result = package.add_audit_record(record, "Test".to_string());

    assert!(result.is_err());
}

#[test]
fn test_package_builder() {
    let collector = create_test_collector();
    let record = create_test_record();

    let package = EvidencePackageBuilder::new("CASE-001".to_string(), collector)
        .add_audit_record(record, "Test evidence".to_string())
        .unwrap()
        .add_metadata("key".to_string(), "value".to_string())
        .build();

    assert_eq!(package.items.len(), 1);
    assert_eq!(package.metadata.get("key"), Some(&"value".to_string()));
}

#[test]
fn test_legal_format_export() {
    let collector = create_test_collector();
    let mut package = EvidencePackage::new("CASE-001".to_string(), collector);

    let record = create_test_record();
    package
        .add_audit_record(record, "Test evidence".to_string())
        .unwrap();

    let legal = package.to_legal_format();

    assert!(legal.contains("DIGITAL EVIDENCE PACKAGE"));
    assert!(legal.contains("CASE-001"));
    assert!(legal.contains("John Doe"));
}

#[test]
fn test_manifest_creation() {
    let collector = create_test_collector();
    let mut package = EvidencePackage::new("CASE-001".to_string(), collector);

    let record = create_test_record();
    package
        .add_audit_record(record, "Test evidence".to_string())
        .unwrap();

    let manifest = package.create_manifest();

    assert!(manifest.contains("EVIDENCE MANIFEST"));
    assert!(manifest.contains("CASE-001"));
}

// Chain of Custody tests
#[test]
fn test_chain_of_custody_creation() {
    let evidence_id = Uuid::new_v4();
    let chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    assert_eq!(chain.evidence_id, evidence_id);
    assert_eq!(chain.description, "Test Evidence");
    assert_eq!(chain.entries.len(), 0);
    assert!(chain.intact);
}

#[test]
fn test_chain_record_collection() {
    let evidence_id = Uuid::new_v4();
    let mut chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    let custodian = Custodian {
        id: "CUST001".to_string(),
        name: "Jane Doe".to_string(),
        role: "Evidence Technician".to_string(),
        organization: "Test Org".to_string(),
    };

    chain.record_collection(
        custodian,
        Some("Evidence Room A".to_string()),
        Some("Initial collection".to_string()),
    );

    assert_eq!(chain.entries.len(), 1);
    assert!(matches!(chain.entries[0].action, CustodyAction::Collected));
}

#[test]
fn test_chain_record_transfer() {
    let evidence_id = Uuid::new_v4();
    let mut chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    let custodian = Custodian {
        id: "CUST002".to_string(),
        name: "John Smith".to_string(),
        role: "Analyst".to_string(),
        organization: "Test Org".to_string(),
    };

    chain.record_transfer(
        "Jane Doe".to_string(),
        "John Smith".to_string(),
        custodian,
        Some("Transfer for analysis".to_string()),
    );

    assert_eq!(chain.entries.len(), 1);
    if let CustodyAction::Transferred { from, to } = &chain.entries[0].action {
        assert_eq!(from, "Jane Doe");
        assert_eq!(to, "John Smith");
    } else {
        panic!("Expected Transferred action");
    }
}

#[test]
fn test_chain_validation() {
    let evidence_id = Uuid::new_v4();
    let mut chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    let custodian = Custodian {
        id: "CUST001".to_string(),
        name: "Jane Doe".to_string(),
        role: "Technician".to_string(),
        organization: "Test Org".to_string(),
    };

    chain.record_collection(custodian.clone(), None, None);
    chain.record_transfer(
        "Jane Doe".to_string(),
        "John Smith".to_string(),
        custodian,
        None,
    );

    assert!(chain.validate());
}

#[test]
fn test_chain_current_custodian() {
    let evidence_id = Uuid::new_v4();
    let mut chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    let custodian = Custodian {
        id: "CUST001".to_string(),
        name: "Jane Doe".to_string(),
        role: "Technician".to_string(),
        organization: "Test Org".to_string(),
    };

    chain.record_collection(custodian.clone(), None, None);

    let current = chain.current_custodian();
    assert!(current.is_some());
    assert_eq!(current.unwrap().name, "Jane Doe");
}

#[test]
fn test_chain_report_generation() {
    let evidence_id = Uuid::new_v4();
    let mut chain = ChainOfCustody::new(evidence_id, "Test Evidence".to_string());

    let custodian = Custodian {
        id: "CUST001".to_string(),
        name: "Jane Doe".to_string(),
        role: "Technician".to_string(),
        organization: "Test Org".to_string(),
    };

    chain.record_collection(custodian, None, None);

    let report = chain.generate_report();
    assert!(report.contains("CHAIN OF CUSTODY REPORT"));
    assert!(report.contains("Jane Doe"));
}

// Forensic Image tests
#[test]
fn test_forensic_image_creation() {
    let image = ForensicImage::new(
        "Server HDD".to_string(),
        ImageFormat::DD,
        "/path/to/image.dd".to_string(),
        1073741824, // 1GB
        "forensic-tech".to_string(),
        "dd v8.30".to_string(),
    );

    assert_eq!(image.source, "Server HDD");
    assert!(matches!(image.format, ImageFormat::DD));
    assert_eq!(image.size_bytes, 1073741824);
    assert!(!image.verified);
}

#[test]
fn test_forensic_image_set_hashes() {
    let mut image = ForensicImage::new(
        "Server HDD".to_string(),
        ImageFormat::E01,
        "/path/to/image.e01".to_string(),
        1073741824,
        "forensic-tech".to_string(),
        "ewfacquire".to_string(),
    );

    image.set_hashes(
        Some("abc123".to_string()),
        Some("def456".to_string()),
        Some("789ghi".to_string()),
    );

    assert_eq!(image.hashes.md5, Some("abc123".to_string()));
    assert_eq!(image.hashes.sha1, Some("def456".to_string()));
    assert_eq!(image.hashes.sha256, Some("789ghi".to_string()));
}

#[test]
fn test_forensic_image_verification() {
    let (path, _guard) = image_file();
    let mut image = ForensicImage::new(
        "Test".to_string(),
        ImageFormat::DD,
        path,
        100_000,
        "tech".to_string(),
        "dd".to_string(),
    );
    image.set_hashes(None, None, Some(IMAGE_SHA256.to_string()));

    assert!(!image.verified);
    #[allow(deprecated)]
    image.mark_verified();
    assert!(image.verified);
}

#[test]
fn test_forensic_image_metadata() {
    let mut image = ForensicImage::new(
        "Test".to_string(),
        ImageFormat::DD,
        "/path/to/image.dd".to_string(),
        1024,
        "tech".to_string(),
        "dd".to_string(),
    );

    image.add_metadata("device".to_string(), "/dev/sda1".to_string());
    image.add_metadata("case".to_string(), "CASE-123".to_string());

    assert_eq!(image.metadata.get("device"), Some(&"/dev/sda1".to_string()));
    assert_eq!(image.metadata.get("case"), Some(&"CASE-123".to_string()));
}

#[test]
fn test_forensic_image_report() {
    let mut image = ForensicImage::new(
        "Server HDD".to_string(),
        ImageFormat::DD,
        "/path/to/image.dd".to_string(),
        1073741824,
        "forensic-tech".to_string(),
        "dd".to_string(),
    );

    image.set_hashes(Some("abc123".to_string()), None, None);
    // The file does not exist: marking it verified now fails closed.
    #[allow(deprecated)]
    image.mark_verified();

    let report = image.generate_report();
    assert!(report.contains("FORENSIC IMAGE REPORT"));
    assert!(report.contains("Server HDD"));
    assert!(report.contains("abc123"));
    assert!(report.contains("Verified: NO"));
}

// Legal Hold tests
#[test]
fn test_legal_hold_creation() {
    let hold = LegalHold::new(
        "CASE-001".to_string(),
        "Document Preservation".to_string(),
        "Preserve all documents related to Project X".to_string(),
        "legal@company.com".to_string(),
    );

    assert_eq!(hold.case_id, "CASE-001");
    assert_eq!(hold.title, "Document Preservation");
    assert_eq!(hold.status, LegalHoldStatus::Active);
    assert!(hold.is_active());
}

#[test]
fn test_legal_hold_add_custodian() {
    let mut hold = LegalHold::new(
        "CASE-001".to_string(),
        "Test Hold".to_string(),
        "Test description".to_string(),
        "legal@company.com".to_string(),
    );

    hold.add_custodian("CUST001".to_string());
    hold.add_custodian("CUST002".to_string());
    hold.add_custodian("CUST001".to_string()); // Duplicate

    assert_eq!(hold.custodians.len(), 2);
}

#[test]
fn test_legal_hold_add_evidence() {
    let mut hold = LegalHold::new(
        "CASE-001".to_string(),
        "Test Hold".to_string(),
        "Test description".to_string(),
        "legal@company.com".to_string(),
    );

    let evidence_id1 = Uuid::new_v4();
    let evidence_id2 = Uuid::new_v4();

    hold.add_evidence(evidence_id1);
    hold.add_evidence(evidence_id2);
    hold.add_evidence(evidence_id1); // Duplicate

    assert_eq!(hold.evidence_ids.len(), 2);
}

#[test]
fn test_legal_hold_release() {
    let mut hold = LegalHold::new(
        "CASE-001".to_string(),
        "Test Hold".to_string(),
        "Test description".to_string(),
        "legal@company.com".to_string(),
    );

    assert!(hold.is_active());
    hold.release();
    assert!(!hold.is_active());
    assert_eq!(hold.status, LegalHoldStatus::Released);
}

#[test]
fn test_legal_hold_suspend() {
    let mut hold = LegalHold::new(
        "CASE-001".to_string(),
        "Test Hold".to_string(),
        "Test description".to_string(),
        "legal@company.com".to_string(),
    );

    hold.suspend();
    assert_eq!(hold.status, LegalHoldStatus::Suspended);
    assert!(!hold.is_active());
}

#[test]
fn test_legal_hold_notice_generation() {
    let mut hold = LegalHold::new(
        "CASE-001".to_string(),
        "Document Preservation".to_string(),
        "Preserve all relevant documents".to_string(),
        "legal@company.com".to_string(),
    );

    hold.add_custodian("John Doe".to_string());
    hold.add_scope("All emails from 2024".to_string());

    let notice = hold.generate_notice();
    assert!(notice.contains("LEGAL HOLD NOTICE"));
    assert!(notice.contains("CASE-001"));
    assert!(notice.contains("John Doe"));
}

// Evidence Search tests
#[test]
fn test_evidence_search_case_id() {
    let collector = create_test_collector();
    let package1 = EvidencePackage::new("CASE-001".to_string(), collector.clone());
    let package2 = EvidencePackage::new("CASE-002".to_string(), collector);

    let packages = vec![package1, package2];

    let query = EvidenceSearchQuery::new().with_case_id("CASE-001".to_string());
    let results = query.search(&packages);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].case_id, "CASE-001");
}

#[test]
fn test_evidence_search_collector() {
    let collector1 = EvidenceCollector {
        id: "COL001".to_string(),
        name: "John Doe".to_string(),
        organization: "Org1".to_string(),
        contact: None,
    };
    let collector2 = EvidenceCollector {
        id: "COL002".to_string(),
        name: "Jane Smith".to_string(),
        organization: "Org2".to_string(),
        contact: None,
    };

    let package1 = EvidencePackage::new("CASE-001".to_string(), collector1);
    let package2 = EvidencePackage::new("CASE-002".to_string(), collector2);

    let packages = vec![package1, package2];

    let query = EvidenceSearchQuery::new().with_collector_id("COL001".to_string());
    let results = query.search(&packages);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].collector.id, "COL001");
}

#[test]
fn test_evidence_search_sealed_status() {
    let collector = create_test_collector();
    let mut package1 = EvidencePackage::new("CASE-001".to_string(), collector.clone());
    package1.seal_with(&signing_key()).unwrap();
    let package2 = EvidencePackage::new("CASE-002".to_string(), collector);

    let packages = vec![package1, package2];

    let query = EvidenceSearchQuery::new().with_sealed(true);
    let results = query.search(&packages);

    assert_eq!(results.len(), 1);
    assert!(results[0].sealed);
}

#[test]
fn test_evidence_search_text() {
    let collector = create_test_collector();
    let mut package1 = EvidencePackage::new("CASE-001".to_string(), collector.clone());
    package1
        .add_metadata(
            "subject".to_string(),
            "Financial fraud investigation".to_string(),
        )
        .unwrap();
    let package2 = EvidencePackage::new("CASE-002".to_string(), collector);

    let packages = vec![package1, package2];

    let query = EvidenceSearchQuery::new().with_text_search("fraud".to_string());
    let results = query.search(&packages);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].case_id, "CASE-001");
}

// Export Workflow tests
#[test]
fn test_export_workflow_creation() {
    let workflow = EvidenceExportWorkflow::new(ExportFormat::JSON);

    assert!(matches!(workflow.format, ExportFormat::JSON));
    assert!(workflow.include_custody);
    assert!(!workflow.include_images);
    assert!(!workflow.encrypt);
    assert!(!workflow.compress);
}

#[test]
fn test_export_workflow_builder() {
    let workflow = EvidenceExportWorkflow::new(ExportFormat::LegalText)
        .with_custody(false)
        .with_images(true)
        .with_encryption(true)
        .with_compression(true);

    assert!(!workflow.include_custody);
    assert!(workflow.include_images);
    assert!(workflow.encrypt);
    assert!(workflow.compress);
}

#[test]
fn test_export_workflow_json_export() {
    let collector = create_test_collector();
    let package = EvidencePackage::new("CASE-001".to_string(), collector);

    let workflow = EvidenceExportWorkflow::new(ExportFormat::JSON);
    let result = workflow.export_package(&package);

    assert!(result.is_ok());
    let output = result.unwrap();
    assert!(output.contains("CASE-001"));
}

#[test]
fn test_export_workflow_legal_text_export() {
    let collector = create_test_collector();
    let package = EvidencePackage::new("CASE-001".to_string(), collector);

    let workflow = EvidenceExportWorkflow::new(ExportFormat::LegalText);
    let result = workflow.export_package(&package);

    assert!(result.is_ok());
    let output = result.unwrap();
    assert!(output.contains("DIGITAL EVIDENCE PACKAGE"));
}

#[path = "tests_new.rs"]
mod new_behaviour;
