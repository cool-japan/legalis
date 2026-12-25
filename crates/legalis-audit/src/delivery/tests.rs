use super::envelope::{
    MAX_DECRYPT_MEMORY_KIB, decrypt_report, encrypt_report_with, is_encrypted_report,
};
use super::*;
use crate::AuditError;
use legalis_crypto::kdf::Argon2idParams;
use proptest::prelude::*;
use tempfile::tempdir;

const REPORT: &[u8] = b"quarterly audit report: 42 decisions\n";

fn fast() -> ReportDeliverer {
    ReportDeliverer::new().with_kdf_params(Argon2idParams::minimum())
}

fn report_file(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("report.txt");
    std::fs::write(&path, REPORT).expect("write report");
    path
}

#[test]
fn test_delivery_config_and_builder() {
    let dir = tempdir().expect("dir");
    let config = DeliveryConfig::new(DeliveryDestination::LocalFile {
        path: dir.path().join("report.pdf"),
    })
    .with_compression(true)
    .with_retry(5, 10);
    assert!(config.compress);
    assert_eq!(config.retry_attempts, 5);
    assert_eq!(config.retry_delay_seconds, 10);

    let configs = DeliveryBuilder::new()
        .add_local(dir.path().join("builder.pdf"))
        .add_slack(
            "https://hooks.slack.com/services/T0/B0/secret".to_string(),
            Some("#audit".to_string()),
        )
        .build();
    assert_eq!(configs.len(), 2);
}

#[test]
fn local_file_delivery_writes_the_report() {
    let dir = tempdir().expect("dir");
    let report = report_file(&dir);
    let dest = dir.path().join("out").join("delivered.txt");
    let config = DeliveryConfig::new(DeliveryDestination::LocalFile { path: dest.clone() });
    let result = DeliveryService::deliver(&report, &config).expect("deliver");
    assert!(result.success, "{result:?}");
    assert_eq!(std::fs::read(&dest).expect("read"), REPORT);
    assert_eq!(
        result.metadata.get("sha256").map(String::as_str),
        Some(legalis_crypto::hash::sha256(REPORT).to_hex().as_str())
    );
}

#[test]
fn compression_is_real_gzip() {
    let compressed = DeliveryService::compress_data(REPORT).expect("compress");
    assert_eq!(&compressed[..2], &[0x1f, 0x8b]);
    let back = oxiarc_deflate::gzip::gzip_decompress(&compressed).expect("decompress");
    assert_eq!(back, REPORT);
}

// ---------------------------------------------------------------------------
// Encryption
// ---------------------------------------------------------------------------

#[test]
fn encryption_is_real_and_authenticated() {
    // 0.1.6 returned the plaintext unchanged.
    let sealed =
        encrypt_report_with(REPORT, "correct horse", Argon2idParams::minimum()).expect("encrypt");
    assert_ne!(sealed.as_slice(), REPORT);
    assert!(!sealed.windows(REPORT.len()).any(|w| w == REPORT));
    assert!(is_encrypted_report(&sealed));
    assert_eq!(
        decrypt_report(&sealed, "correct horse").expect("decrypt"),
        REPORT
    );
    assert!(matches!(
        decrypt_report(&sealed, "wrong horse"),
        Err(AuditError::TamperDetected(_))
    ));
    // A changed ciphertext byte.
    let mut tampered = sealed.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(decrypt_report(&tampered, "correct horse").is_err());
    // A changed header (salt) is authenticated too.
    let mut header = sealed.clone();
    let salt_at = sealed
        .windows(1)
        .position(|w| w == b"$")
        .map(|p| p + 40)
        .unwrap_or(20);
    header[salt_at] = if header[salt_at] == b'A' { b'B' } else { b'A' };
    assert!(decrypt_report(&header, "correct horse").is_err());
    assert!(encrypt_report_with(REPORT, "", Argon2idParams::minimum()).is_err());
    assert!(decrypt_report(b"not encrypted", "x").is_err());
}

#[test]
#[ignore = "derives a key with the recommended 64 MiB Argon2id cost (slow in debug builds)"]
fn encrypt_data_uses_the_recommended_cost() {
    let sealed = DeliveryService::encrypt_data(REPORT, "k").expect("encrypt");
    assert_eq!(decrypt_report(&sealed, "k").expect("decrypt"), REPORT);
}

#[test]
fn hostile_kdf_cost_is_refused_before_derivation() {
    let sealed = encrypt_report_with(REPORT, "k", Argon2idParams::minimum()).expect("encrypt");
    let text = String::from_utf8_lossy(&sealed[7..]).into_owned();
    let spec_end = text.find("LGAE").unwrap_or(0);
    let spec = &text[..spec_end];
    let m = format!("m={}", Argon2idParams::minimum().memory_kib());
    let huge = spec.replacen(&m, &format!("m={}", MAX_DECRYPT_MEMORY_KIB * 2), 1);
    let mut forged = sealed[..5].to_vec();
    forged.extend_from_slice(&u16::try_from(huge.len()).unwrap_or(0).to_be_bytes());
    forged.extend_from_slice(huge.as_bytes());
    forged.extend_from_slice(&sealed[7 + spec.len()..]);
    let err = decrypt_report(&forged, "k").expect_err("refused");
    assert!(err.to_string().contains("memory"), "{err}");
}

#[test]
fn encrypted_local_delivery_decrypts_and_missing_key_is_not_configured() {
    let dir = tempdir().expect("dir");
    let report = report_file(&dir);
    let dest = dir.path().join("sealed.bin");
    let config = DeliveryConfig::new(DeliveryDestination::LocalFile { path: dest.clone() })
        .with_compression(true)
        .with_encryption(true, Some("passphrase".into()));
    let result = fast().deliver(&report, &config).expect("deliver");
    assert!(result.success);
    let sealed = std::fs::read(&dest).expect("read");
    let gz = decrypt_report(&sealed, "passphrase").expect("decrypt");
    assert_eq!(
        oxiarc_deflate::gzip::gzip_decompress(&gz).expect("gunzip"),
        REPORT
    );

    // 0.1.6 delivered the plain report when no key was given.
    let plain_dest = dir.path().join("never.bin");
    let config = DeliveryConfig::new(DeliveryDestination::LocalFile {
        path: plain_dest.clone(),
    })
    .with_encryption(true, None);
    let err = fast().deliver(&report, &config).expect_err("refused");
    assert!(err.is_not_configured(), "{err}");
    let legacy = DeliveryService::deliver(&report, &config).expect("result");
    assert!(!legacy.success);
    assert_eq!(
        legacy.metadata.get("failure").map(String::as_str),
        Some("not_configured")
    );
    assert!(!plain_dest.exists());
}

fn mutate(bytes: &[u8], position: usize, byte: u8, kind: u8) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let at = position % out.len().max(1);
    match kind % 4 {
        0 => out[at] = byte,
        1 => out.insert(at, byte),
        2 => {
            out.remove(at);
        }
        _ => out.truncate(at),
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Mutated encrypted reports never panic and never decrypt to anything
    /// but the original report.
    #[test]
    fn mutated_encrypted_reports_never_decrypt_falsely(
        position in 0usize..512,
        byte in any::<u8>(),
        kind in any::<u8>(),
    ) {
        let sealed = encrypt_report_with(REPORT, "pw", Argon2idParams::minimum())
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mutated = mutate(&sealed, position, byte, kind);
        if let Ok(plain) = decrypt_report(&mutated, "pw") {
            prop_assert_eq!(plain, REPORT.to_vec());
        }
    }
}

#[test]
fn debug_output_hides_secrets() {
    let dest = DeliveryDestination::Email {
        to: vec!["a@example.org".into()],
        cc: None,
        subject: "s".into(),
        body: "b".into(),
        smtp_server: "smtp.example.org".into(),
        smtp_port: 587,
        username: Some("user@example.org".into()),
        password: Some("hunter2".into()),
    };
    let s3 = DeliveryDestination::S3 {
        bucket: "b".into(),
        key_prefix: "p".into(),
        region: "r".into(),
        endpoint: None,
        access_key: "AKIA".into(),
        secret_key: "very-secret".into(),
    };
    let slack = DeliveryDestination::Slack {
        webhook_url: "https://hooks.slack.com/services/T0/B0/xoxsecret".into(),
        channel: None,
        username: None,
        icon_emoji: None,
    };
    let auth = WebhookAuth::Bearer {
        token: "tok-123".into(),
    };
    let config = DeliveryConfig::new(slack.clone()).with_encryption(true, Some("pass-xyz".into()));
    let text = format!("{dest:?} {s3:?} {slack:?} {auth:?} {config:?}");
    for secret in ["hunter2", "very-secret", "xoxsecret", "tok-123", "pass-xyz"] {
        assert!(!text.contains(secret), "{secret} leaked in {text}");
    }
    assert!(text.contains("hooks.slack.com"));
}

#[tokio::test(flavor = "current_thread")]
async fn blocking_delivery_inside_a_runtime_does_not_panic() {
    let dir = tempdir().expect("dir");
    let report = report_file(&dir);
    let dest = dir.path().join("in-runtime.txt");
    let config = DeliveryConfig::new(DeliveryDestination::LocalFile { path: dest.clone() });
    let result = DeliveryService::deliver(&report, &config).expect("deliver");
    assert!(result.success);
    let again = fast()
        .deliver_async(&report, &config)
        .await
        .expect("async deliver");
    assert!(again.success);
}

#[cfg(not(feature = "net"))]
#[test]
fn network_destinations_are_unsupported_without_net() {
    let dir = tempdir().expect("dir");
    let report = report_file(&dir);
    let config = DeliveryConfig::new(DeliveryDestination::Teams {
        webhook_url: "https://example.invalid/x".into(),
    });
    let err = fast().deliver(&report, &config).expect_err("unsupported");
    assert!(err.is_unsupported());
}

#[cfg(feature = "net")]
#[path = "net_tests.rs"]
mod net_tests;
