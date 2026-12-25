//! Probes for the slice-06 items: each one states what the code claims to do
//! and failed on the 0.1.6 code, which pretended to. They stay as regression
//! tests. Two were adapted to the implementation since: the hash-masking
//! probe sets a key (0.1.6 had none to set), and the algorithm probe names
//! the three schemes that must not be merely planned.

use super::super::*;
use legalis_core::{Effect, EffectType};

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "grant"))
}

#[test]
fn probe_import_new_version_of_unchanged_statute_adds_no_version() {
    use government_import::*;
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "Same"), "JP"))
        .unwrap();
    let importer = BulkImporter::new().with_strategy(ImportStrategy::NewVersion);
    let source = ImportSource::new("gov", "local", GovernmentDataFormat::Json);
    let result = importer.import(
        &mut registry,
        &source,
        vec![StatuteEntry::new(statute("S1", "Same"), "JP")],
    );
    assert_eq!(result.failed, 0);
    // The source carries the statute already on record: no new version.
    assert_eq!(registry.list_versions("S1"), vec![1]);
    assert_eq!(result.skipped, 1);
}

#[test]
fn probe_import_auto_enrich_tags_the_statute() {
    use government_import::*;
    let mut registry = StatuteRegistry::new();
    let importer = BulkImporter::new().with_auto_enrich(true);
    let source = ImportSource::new("gov", "local", GovernmentDataFormat::Json);
    let result = importer.import(
        &mut registry,
        &source,
        vec![StatuteEntry::new(
            statute("PC-1", "Criminal Penal Code"),
            "JP",
        )],
    );
    assert_eq!(result.imported, 1);
    let entry = registry.get_uncached("PC-1").unwrap();
    assert!(
        entry.tags.iter().any(|t| t == "criminal"),
        "{:?}",
        entry.tags
    );
}

#[test]
fn probe_notification_on_unreachable_webhook_is_not_sent() {
    use notifications::*;
    let mut manager = NotificationManager::new();
    let notification = Notification::new("u1", NotificationType::TaskAssigned, "t", "m")
        .with_channel(NotificationChannel::Webhook {
            url: "https://hook.invalid/n".into(),
        });
    let id = notification.notification_id;
    manager.send(notification);
    let stored = manager.for_user("u1");
    let n = stored.iter().find(|n| n.notification_id == id).unwrap();
    assert!(!n.is_sent(), "nothing reached the webhook");
}

#[test]
fn probe_ml_dsa_65_is_implemented() {
    use quantum_safe::*;
    assert!(SignatureScheme::MlDsa65.is_implemented());
    assert!(SignatureScheme::SlhDsaSha2128s.is_implemented());
    let registry = PqAlgorithmRegistry::with_defaults();
    let planned: Vec<&str> = registry.planned().iter().map(|d| d.id.as_str()).collect();
    for id in ["ml-dsa-65", "slh-dsa-sha2-128s", "ml-kem-768"] {
        assert!(!planned.contains(&id), "{id} is still only planned");
    }
}

#[test]
fn probe_cloned_merkle_signer_refuses_a_used_leaf() {
    use quantum_safe::*;
    let mut first = MerkleSigner::from_seed([1u8; 32], 2).unwrap();
    let mut second = first.clone();
    first.sign(0, b"one").unwrap();
    assert!(second.sign(0, b"two").is_err(), "leaf 0 signed twice");
}

#[test]
fn probe_pii_email_span_is_the_address() {
    let detector = PiiDetector::new();
    let result = detector.scan("S1", "Contact john.doe@example.com today");
    let emails = result.by_type(&PiiFieldType::Email);
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].value, "john.doe@example.com");
    assert_eq!(emails[0].position, 8);
}

#[test]
fn probe_pii_phone_is_reported_once() {
    let detector = PiiDetector::new();
    let result = detector.scan("S1", "Call 555-123-4567 now");
    assert_eq!(result.by_type(&PiiFieldType::PhoneNumber).len(), 1);
    let ssn = detector.scan("S1", "SSN 123-45-6789 on file");
    assert_eq!(ssn.by_type(&PiiFieldType::NationalId).len(), 1);
}

#[test]
fn probe_closest_node_uses_measured_latency() {
    use global_network::*;
    let mesh = RegistryMesh::new();
    let mut vantage = RegistryNode::new(GeographicRegion::AsiaPacific, "https://ap".into());
    vantage.status = NodeStatus::Maintenance;
    let vantage_id = mesh.register_node(vantage);
    let na = mesh.register_node(RegistryNode::new(
        GeographicRegion::NorthAmerica,
        "https://na".into(),
    ));
    let eu = mesh.register_node(RegistryNode::new(
        GeographicRegion::EuropeanUnion,
        "https://eu".into(),
    ));
    // The static table says AP->NA 150 ms and AP->EU 200 ms; the
    // measurements say otherwise.
    mesh.set_latency(vantage_id, na, 300);
    mesh.set_latency(vantage_id, eu, 40);
    let closest = mesh.closest_node(&GeographicRegion::AsiaPacific).unwrap();
    assert_eq!(closest.node_id, eu);
}

#[test]
fn probe_strict_policy_refuses_a_node_without_encryption() {
    use global_network::*;
    let manager = SovereigntyManager::new();
    manager.add_policy(
        "EU".into(),
        SovereigntyPolicy::strict(GeographicRegion::EuropeanUnion),
    );
    let node = RegistryNode::new(GeographicRegion::EuropeanUnion, "https://eu".into());
    assert!(
        !manager.validate_storage("EU", &node),
        "require_encryption is set and nothing says the node encrypts"
    );
}

#[test]
fn probe_tenant_registry_holds_the_tenants_statutes() {
    use multi_tenant::*;
    let mt = MultiTenantRegistry::new();
    let t = TenantId::new("t1");
    mt.create_tenant(TenantMetadata::new(t.clone(), "T1"))
        .unwrap();
    mt.with_tenant_registry(&t, |r| {
        r.register(StatuteEntry::new(statute("S1", "x"), "JP"))
    })
    .unwrap()
    .unwrap();
    let copy = mt.get_tenant_registry(&t).unwrap();
    assert_eq!(copy.count(), 1);
}

#[test]
fn probe_statute_quota_is_enforced() {
    use multi_tenant::*;
    let mt = MultiTenantRegistry::new();
    let t = TenantId::new("t1");
    let quotas = TenantQuotas {
        max_statutes: Some(1),
        ..TenantQuotas::default()
    };
    mt.create_tenant(TenantMetadata::new(t.clone(), "T1").with_quotas(quotas))
        .unwrap();
    let outcome = mt.with_tenant_registry(&t, |r| {
        let a = r.register(StatuteEntry::new(statute("S1", "x"), "JP"));
        let b = r.register(StatuteEntry::new(statute("S2", "y"), "JP"));
        a.is_ok() && b.is_ok()
    });
    assert!(
        matches!(outcome, Err(TenantError::QuotaExceeded { .. })),
        "{outcome:?}"
    );
    let usage = mt.get_usage_metrics(&t).unwrap();
    assert!(usage.statute_count <= 1, "{}", usage.statute_count);
}

#[test]
#[allow(deprecated)]
fn probe_self_signed_tampered_statute_is_not_verified() {
    use quantum_safe::*;
    let genuine = StatuteEntry::new(statute("S1", "Genuine"), "JP");
    let mut tampered = genuine.clone();
    tampered.statute.title = "Tampered".into();
    let mut attacker = StatuteSigner::from_seed([66u8; 32], 2).unwrap();
    let forged = attacker.sign_entry(0, &tampered).unwrap();
    assert!(
        !matches!(forged.verify(&tampered), Ok(true)),
        "a signature that brings its own key proves nothing"
    );
}

#[test]
#[allow(deprecated)]
fn probe_self_signed_audit_trail_is_not_verified() {
    use quantum_safe::*;
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "x"), "JP"))
        .unwrap();
    let events = registry.all_events();
    let trail = QuantumAuditTrail::from_events(&events, QuantumHashAlgorithm::Sha512).unwrap();
    let mut attacker = MerkleSigner::from_seed([67u8; 32], 2).unwrap();
    let forged = trail.sign(&mut attacker, 0).unwrap();
    let verdict = forged.verify(&events);
    assert!(
        !matches!(verdict, Ok(ref v) if v.verified),
        "an audit trail signed by an unknown key is not verified"
    );
}

#[test]
fn probe_transaction_failure_leaves_registry_unchanged() {
    use crate::transaction::Transaction;
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S1", "x"), "JP"))
        .unwrap();
    let events_before = registry.event_count();
    let result = Transaction::new()
        .add_tag("S1", "a")
        .add_tag("missing", "b")
        .commit(&mut registry);
    assert!(result.is_err(), "a failed operation fails the transaction");
    assert!(registry.get_uncached("S1").unwrap().tags.is_empty());
    assert_eq!(registry.event_count(), events_before);
}

#[test]
fn probe_hash_masking_distinguishes_values() {
    let content_a = "alice@example.com";
    let content_b = "bobby@example.com";
    let detector = PiiDetector::new()
        .with_masking_strategy(MaskingStrategy::Hash)
        .with_pseudonym_key(legalis_crypto::secret::SecretBytes::from_vec(vec![9; 32]))
        .unwrap();
    let scan = |c: &str| {
        PiiScanResult::new(
            "S".into(),
            vec![PiiDetection::new(PiiFieldType::Email, c.into(), 0, 0.9)],
        )
    };
    let a = detector.mask(content_a, &scan(content_a));
    let b = detector.mask(content_b, &scan(content_b));
    assert_ne!(a, b, "a hash of two different values is not the same token");
    assert!(!a.contains("alice"));
}
