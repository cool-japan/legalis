//! Files, directories and services.

use super::*;
use crate::batch::{BatchConfig, BatchProcessor};
use crate::*;
use legalis_core::*;
use std::path::PathBuf;

const RULE: &str = "RULE A WHEN age >= 18 THEN P MAY one";
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut v = vec![];
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(&d).expect("test") {
            let p = e.expect("test").path();
            if p.is_dir() {
                open.push(p)
            } else {
                v.push(p.strip_prefix(dir).expect("test").display().to_string())
            }
        }
    }
    v.sort();
    v
}

/// The default configuration has the output directory inside the source directory ("." and
/// "./output", recursive). A second run converts the same sources to the same outputs.
#[test]
fn a_second_batch_run_does_not_convert_its_own_output() {
    let d = tempfile::tempdir().expect("test");
    std::fs::write(d.path().join("a.l4"), RULE).expect("test");
    let run = || {
        let cfg = batch::BatchConfig::new(d.path(), d.path().join("output"))
            .with_source_format(LegalFormat::L4)
            .with_target_format(LegalFormat::L4);
        batch::BatchProcessor::new(cfg).process().expect("test")
    };
    run();
    let first = names(d.path());
    let r = run();
    assert_eq!((names(d.path()), r.total_files), (first, 1));
}

/// Two spellings of one output path are one path.
#[cfg(feature = "async")]
#[tokio::test]
async fn async_batch_never_writes_one_file_twice() {
    let d = tempfile::tempdir().expect("test");
    let p = |n: &str| d.path().join(n).to_string_lossy().into_owned();
    std::fs::write(p("a"), RULE).expect("test");
    std::fs::write(p("b"), RULE.replace("one", "two")).expect("test");
    let j = |i: &str, o: &str| {
        (
            p(i),
            format!("{}/{o}", d.path().display()),
            LegalFormat::L4,
            LegalFormat::L4,
        )
    };
    let r = async_converter::AsyncConverter::new()
        .batch_convert_files(vec![j("a", "out"), j("b", "./out")])
        .await;
    assert_eq!(
        r.iter().filter(|r| r.is_ok()).count(),
        1,
        "both report success for one file"
    );
}

/// A client that asks to fail on warnings gets no document that lost a condition.
#[test]
fn rest_fail_on_warnings_refuses_a_lost_condition() {
    let options = rest_api::ConversionOptions {
        fail_on_warnings: true,
        ..Default::default()
    };
    let r = rest_api::RestApiService::new().handle_convert(rest_api::ConvertRequest {
        source: "RULE A WHEN age >= 18 THEN P MAY one".into(),
        source_format: LegalFormat::L4,
        target_format: LegalFormat::Solidity,
        options,
    });
    let r = r.map(|r| r.report.unsupported_features);
    assert!(r.is_err(), "answered with losses {r:?}");
}

/// What genuine 0.1.6 code wrote for the statutes `adult-rights`, `tax-duty` and `ban`: each
/// export format as `<format>.txt`, the state files of the batch, incremental and resumable
/// conversions, and `counts.json` with the number of statutes that 0.1.6 read back. The
/// directory names in the state files are shortened to relative ones.
fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/review_tests/v016")
}

/// The state of 0.1.6 is read.
#[test]
fn state_of_0_1_6_is_read() {
    let dir = fixtures();
    assert!(streaming_v2::IncrementalUpdater::open(dir.join("incremental.json")).is_ok());
    let c = batch::BatchCheckpoint::load(dir.join("batch.yaml")).expect("test");
    assert!(c.is_complete() && c.completed_files.len() == 2);
    assert!(batch::BatchConfig::from_yaml_file(dir.join("config.yaml")).is_ok());
    let j = streaming_v2::ResumableJob::new("job1".into(), dir.join("job"));
    assert!(j.is_complete());
    let u = universal_format::UniversalLegalDocument::from_json(
        &std::fs::read_to_string(dir.join("ulf.json")).expect("test"),
    )
    .expect("test");
    let s = u.to_statute().expect("test");
    assert_eq!(s.preconditions.len(), 2, "{s:?}");
    assert_eq!(s.effect.effect_type, EffectType::Obligation);
}

/// Statutes that 0.1.6 exported are not fewer when 0.1.7 reads them, unless the report names them.
#[test]
fn exports_of_0_1_6_keep_their_statutes() {
    let dir = fixtures();
    let counts = std::fs::read_to_string(dir.join("counts.json")).expect("the counts");
    let counts: std::collections::BTreeMap<String, usize> =
        serde_json::from_str(&counts).expect("the counts");
    let mut bad = vec![];
    let mut read = 0;
    for f in formats() {
        let Some(old) = counts.get(&format!("{f:?}")) else {
            continue;
        };
        read += 1;
        let text = std::fs::read_to_string(dir.join(format!("{f:?}.txt"))).expect("a fixture");
        match LegalConverter::new().import(&text, f) {
            Ok((new, r)) => {
                let notes = format!("{:?}{:?}", r.unsupported_features, r.warnings);
                if new.len() < *old && !notes.contains("adult-rights") {
                    bad.push(format!("{f:?}: {} -> {}", old, new.len()))
                }
            }
            Err(e) => bad.push(format!("{f:?}: {e}")),
        }
    }
    assert_eq!(read, counts.len());
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// Neither Debug nor an error text shows a credential of a webhook.
#[test]
fn webhook_credentials_are_not_shown() {
    use webhooks::*;
    let hook = HttpWebhook::new("http://user:hunter2@127.0.0.1:1/x?token=hunter3".into())
        .with_header("Authorization".into(), "Bearer hunter4".into())
        .with_timeout(500);
    let delivery = HttpDelivery::new(hook.clone()).with_secret(
        legalis_net::webhook::WebhookSecret::new(b"hunter5-hunter5-hunter5-hunter5-".to_vec())
            .expect("test"),
    );
    let payload = WebhookPayload::conversion_started("c".into(), LegalFormat::L4, LegalFormat::L4);
    let e = hook.deliver(&payload).expect_err("test");
    let bad = hook
        .clone()
        .with_header("X-Key\n".into(), "hunter6".into())
        .deliver(&payload)
        .expect_err("test");
    let all = format!("{hook:?} {delivery:?} {e} {e:?} {bad} {bad:?}");
    assert!(!all.contains("hunter"), "{all}");
}

/// The cache on disk refuses a changed file and never answers for another source.
#[test]
fn a_damaged_cache_entry_is_refused() {
    let d = tempfile::tempdir().expect("test");
    let c = performance::PersistentCache::with_disk_cache(5, d.path()).expect("test");
    let (s, r) = LegalConverter::new()
        .import(RULE, LegalFormat::L4)
        .expect("test");
    c.try_put(RULE, LegalFormat::L4, s, r).expect("test");
    let f = std::fs::read_dir(d.path())
        .expect("test")
        .next()
        .expect("test")
        .expect("test")
        .path();
    let text = std::fs::read_to_string(&f)
        .expect("test")
        .replace("18", "81");
    std::fs::write(&f, text).expect("test");
    let again = performance::PersistentCache::with_disk_cache(5, d.path()).expect("test");
    assert!(again.try_get(RULE, LegalFormat::L4).is_err());
    assert!(again.get(RULE, LegalFormat::L4).is_none());
}

/// A very long retention is an error or a plan, not a panic.
#[test]
fn a_long_retention_does_not_panic() {
    use future_proof::archive::ArchivalStrategy;
    let s = ArchivalStrategy {
        retention_years: 1_000_000,
        ..ArchivalStrategy::standard()
    };
    let r = std::panic::catch_unwind(|| {
        let _ = s.plan(&[]);
    });
    assert!(r.is_ok());
}

#[test]
fn o_an_output_that_exists_does_not_skip_the_others() -> TestResult {
    let dir = std::env::temp_dir().join(format!("interop-probe-skip-{}", std::process::id()));
    let (from, to) = (dir.join("in"), dir.join("out"));
    std::fs::create_dir_all(&from)?;
    std::fs::create_dir_all(&to)?;
    std::fs::write(from.join("a.l4"), "RULE a WHEN age >= 18 THEN P MAY vote")?;
    let base = || {
        BatchConfig::new(&from, &to)
            .with_source_format(LegalFormat::L4)
            .with_max_parallel(1)
    };
    BatchProcessor::new(base().with_target_format(LegalFormat::Catala)).process()?;
    let first = std::fs::read_dir(&to)?.count();
    let config = base()
        .with_target_format(LegalFormat::Catala)
        .with_target_format(LegalFormat::LegalRuleML)
        .with_skip_existing(true);
    BatchProcessor::new(config).process()?;
    let second = std::fs::read_dir(&to)?.count();
    std::fs::remove_dir_all(&dir)?;
    assert_eq!(
        (first, second),
        (1, 2),
        "the second format was never written"
    );
    Ok(())
}

/// An output that another conversion of the batch reads is not written; one that replaces its
/// own input is.
#[cfg(feature = "async")]
#[tokio::test]
async fn async_batch_does_not_overwrite_a_source_of_another() {
    let d = tempfile::tempdir().expect("test");
    let p = |n: &str| d.path().join(n).to_string_lossy().into_owned();
    std::fs::write(p("a"), RULE).expect("test");
    std::fs::write(p("b"), RULE.replace("one", "two")).expect("test");
    let j = |i: &str, o: &str| (p(i), p(o), LegalFormat::L4, LegalFormat::L4);
    let r = async_converter::AsyncConverter::new()
        .batch_convert_files(vec![j("a", "b"), j("b", "b")])
        .await;
    assert_eq!(
        r.iter().map(Result::is_ok).collect::<Vec<_>>(),
        [false, true]
    );
    assert!(
        std::fs::read_to_string(p("b"))
            .expect("test")
            .contains("two")
    );
}
