//! Backup verification restores the backup and compares what came back.

use super::*;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use proptest::prelude::*;

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn registry() -> crate::StatuteRegistry {
    let mut registry = crate::StatuteRegistry::new().with_clock(Arc::new(FixedClock::new(at())));
    for (id, title) in [("a", "Alpha Act"), ("b", "Beta Act"), ("c", "Gamma Act")] {
        let statute = Statute::new(id, title, Effect::new(EffectType::Grant, "grant"));
        let registered = registry.register(crate::StatuteEntry::new(statute, "JP"));
        assert!(registered.is_ok());
    }
    registry
}

fn metadata_for(bytes: &[u8], records: usize) -> BackupMetadata {
    BackupMetadata {
        backup_id: Uuid::from_u128(7),
        created_at: at(),
        size_bytes: bytes.len() as u64,
        checksum: backup_checksum(bytes),
        record_count: records,
    }
}

fn verifier() -> BackupVerifier {
    BackupVerifier::new().with_clock(Arc::new(FixedClock::new(at())))
}

fn backup_bytes(registry: &crate::StatuteRegistry) -> Vec<u8> {
    registry
        .export_backup(None)
        .unwrap_or_else(|e| panic!("export: {e}"))
        .into_bytes()
}

#[test]
#[allow(deprecated)]
fn a_caller_supplied_checksum_does_not_count_as_a_restoration_test() {
    let verifier = BackupVerifier::new();
    let metadata = metadata_for(b"whatever", 3);
    let verification = verifier.verify_backup(&metadata, metadata.checksum.clone(), 3);
    assert!(verification.integrity_check);
    assert!(verification.completeness_check);
    assert!(!verification.restoration_test);
    assert!(!verification.is_valid());
}

#[test]
fn a_faithful_backup_restores_and_verifies() {
    let registry = registry();
    let bytes = backup_bytes(&registry);
    let manifest = BackupManifest::of_registry(&registry).unwrap_or_else(|e| panic!("{e}"));
    let verification =
        verifier().verify_backup_bytes(&metadata_for(&bytes, 3), &bytes, Some(&manifest));
    assert!(verification.is_valid(), "{:?}", verification.errors);
    assert_eq!(verification.score(), 1.0);
    assert_eq!(verification.verified_at, at());
}

#[test]
fn a_flipped_byte_fails_the_checksum() {
    let registry = registry();
    let bytes = backup_bytes(&registry);
    let metadata = metadata_for(&bytes, 3);
    let mut tampered = bytes.clone();
    let middle = tampered.len() / 2;
    tampered[middle] ^= 0x01;
    let verification = verifier().verify_backup_bytes(&metadata, &tampered, None);
    assert!(!verification.integrity_check);
    assert!(!verification.is_valid());
    assert!(
        verification
            .errors
            .iter()
            .any(|e| e.contains("Checksum mismatch"))
    );
}

#[test]
fn an_altered_statute_with_a_recomputed_checksum_fails_the_manifest() {
    let registry = registry();
    let manifest = BackupManifest::of_registry(&registry).unwrap_or_else(|e| panic!("{e}"));
    let mut document: serde_json::Value =
        serde_json::from_slice(&backup_bytes(&registry)).unwrap_or_default();
    document["statutes"][0]["statute"]["title"] = serde_json::json!("Forged Act");
    let bytes = serde_json::to_vec(&document).unwrap_or_default();
    let verification =
        verifier().verify_backup_bytes(&metadata_for(&bytes, 3), &bytes, Some(&manifest));
    assert!(verification.integrity_check, "the checksum was recomputed");
    assert!(!verification.restoration_test);
    assert!(
        verification
            .errors
            .iter()
            .any(|e| e.contains("differs from the manifest")),
        "{:?}",
        verification.errors
    );
}

#[test]
fn duplicate_entries_collapse_and_fail_completeness() {
    let registry = registry();
    let mut document: serde_json::Value =
        serde_json::from_slice(&backup_bytes(&registry)).unwrap_or_default();
    let first = document["statutes"][0].clone();
    if let Some(list) = document["statutes"].as_array_mut() {
        list.push(first);
    }
    let bytes = serde_json::to_vec(&document).unwrap_or_default();
    let verification = verifier().verify_backup_bytes(&metadata_for(&bytes, 4), &bytes, None);
    assert!(
        !verification.completeness_check,
        "{:?}",
        verification.errors
    );
    assert!(!verification.is_valid());
}

#[test]
fn garbage_and_unsupported_checksums_are_reported() {
    let bytes = b"not a backup".to_vec();
    let mut metadata = metadata_for(&bytes, 0);
    metadata.checksum = "md5:0123".to_string();
    let verification = verifier().verify_backup_bytes(&metadata, &bytes, None);
    assert!(!verification.integrity_check);
    assert!(!verification.restoration_test);
    assert!(
        verification
            .errors
            .iter()
            .any(|e| e.contains("Unsupported checksum"))
    );
    assert!(
        verification
            .errors
            .iter()
            .any(|e| e.contains("Restoration failed"))
    );
}

#[cfg(feature = "compression")]
#[test]
fn a_gzip_backup_is_decompressed_and_restored() {
    let registry = registry();
    let bytes = registry
        .export_compressed_backup(None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
    let manifest = BackupManifest::of_registry(&registry).unwrap_or_else(|e| panic!("{e}"));
    let verification =
        verifier().verify_backup_bytes(&metadata_for(&bytes, 3), &bytes, Some(&manifest));
    assert!(verification.is_valid(), "{:?}", verification.errors);
}

#[cfg(not(feature = "compression"))]
#[test]
fn a_gzip_backup_needs_the_compression_feature() {
    let bytes = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    let verification = verifier().verify_backup_bytes(&metadata_for(&bytes, 0), &bytes, None);
    assert!(!verification.restoration_test);
    assert!(
        verification
            .errors
            .iter()
            .any(|e| e.contains("compression")),
        "{:?}",
        verification.errors
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Mutated valid backups never panic the verifier and never verify
    /// against the original metadata and manifest.
    #[test]
    fn mutated_backups_never_verify(
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        truncate in proptest::option::of(any::<prop::sample::Index>()),
    ) {
        let registry = registry();
        let original = backup_bytes(&registry);
        let manifest = BackupManifest::of_registry(&registry).unwrap_or_else(|e| panic!("{e}"));
        let metadata = metadata_for(&original, 3);
        let mut mutated = original.clone();
        for (index, byte) in &edits {
            let i = index.index(mutated.len());
            mutated[i] = *byte;
        }
        if let Some(cut) = truncate {
            mutated.truncate(cut.index(mutated.len()));
        }
        prop_assume!(mutated != original);
        let verification = verifier().verify_backup_bytes(&metadata, &mutated, Some(&manifest));
        prop_assert!(!verification.integrity_check);
        prop_assert!(!verification.is_valid());
        // With a checksum recomputed for the mutated bytes, whatever is
        // restored must still match the manifest to pass.
        let recomputed = metadata_for(&mutated, 3);
        let second = verifier().verify_backup_bytes(&recomputed, &mutated, Some(&manifest));
        if second.restoration_test {
            prop_assert!(second.errors.iter().all(|e| !e.contains("manifest")));
        }
    }
}
