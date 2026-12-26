use super::command::{CommandBackend, parse_prediction};
use super::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixed {
    calls: Arc<AtomicUsize>,
    batch_calls: Arc<AtomicUsize>,
    ready: bool,
}

impl Fixed {
    fn new() -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let batch = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: calls.clone(),
                batch_calls: batch.clone(),
                ready: true,
            },
            calls,
            batch,
        )
    }
}

fn label_for(hypothesis: &str) -> (EntailmentLabel, f64) {
    if hypothesis.contains("not") {
        (EntailmentLabel::Contradicts, 0.9)
    } else if hypothesis.contains("maybe") {
        (EntailmentLabel::Neutral, 0.6)
    } else {
        (EntailmentLabel::Entails, 0.95)
    }
}

impl NeuralBackend for Fixed {
    fn predict_entailment(&self, _p: &str, h: &str) -> Result<EntailmentPrediction, NeuralError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (l, c) = label_for(h);
        Ok(EntailmentPrediction::new(l, c))
    }
    fn batch_predict(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError> {
        self.batch_calls.fetch_add(1, Ordering::SeqCst);
        Ok(pairs
            .iter()
            .map(|(_, h)| {
                let (l, c) = label_for(h);
                EntailmentPrediction::new(l, c)
            })
            .collect())
    }
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, NeuralError> {
        Ok(vec![text.len() as f32])
    }
    fn backend_name(&self) -> &str {
        "fixed"
    }
    fn is_ready(&self) -> bool {
        self.ready
    }
}

#[test]
fn backend_answer_is_returned() {
    // 0.1.6 never called the backend.
    let (backend, calls, _) = Fixed::new();
    let checker = EntailmentChecker::new().with_backend(Box::new(backend));
    let p = checker
        .check_entailment("All adults may vote", "A 25-year-old may vote")
        .unwrap();
    assert_eq!(p.label, EntailmentLabel::Entails);
    assert_eq!(p.confidence, 0.95);
    let n = checker
        .check_entailment("All adults may vote", "A minor may not vote")
        .unwrap();
    assert_eq!(n.label, EntailmentLabel::Contradicts);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // The &self path neither caches nor counts.
    assert_eq!(checker.cache_size(), 0);
    assert_eq!(checker.stats().total_checks, 0);
}

#[test]
fn cached_check_caches_and_counts() {
    let (backend, calls, _) = Fixed::new();
    let mut checker = EntailmentChecker::new().with_backend(Box::new(backend));
    let a = checker.check_entailment_cached("p", "h1").unwrap();
    let b = checker.check_entailment_cached("p", "h1").unwrap();
    assert_eq!(a, b);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    checker.check_entailment_cached("p", "h not").unwrap();
    checker.check_entailment_cached("p", "h maybe").unwrap();
    let s = checker.stats();
    assert_eq!((s.total_checks, s.cache_hits, s.cache_misses), (4, 1, 3));
    assert_eq!(
        (s.entails_count, s.contradicts_count, s.neutral_count),
        (2, 1, 1)
    );
    assert!((s.cache_hit_rate() - 0.25).abs() < 1e-12);
    assert_eq!(checker.cache_size(), 3);
    // &self lookups see the cache.
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    checker.check_entailment("p", "h1").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    checker.clear_cache();
    assert_eq!(checker.cache_size(), 0);
}

#[test]
fn cache_is_bounded_and_can_be_disabled() {
    let (backend, calls, _) = Fixed::new();
    let mut checker = EntailmentChecker::new()
        .with_backend(Box::new(backend))
        .with_cache_capacity(2);
    for h in ["a", "b", "c"] {
        checker.check_entailment_cached("p", h).unwrap();
    }
    assert_eq!(checker.cache_size(), 2);
    // "a" was evicted, "c" is cached.
    checker.check_entailment_cached("p", "c").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    checker.check_entailment_cached("p", "a").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    let (backend, _, _) = Fixed::new();
    let mut off = EntailmentChecker::new()
        .with_backend(Box::new(backend))
        .with_cache_capacity(0);
    off.check_entailment_cached("p", "h").unwrap();
    assert_eq!(off.cache_size(), 0);
}

#[test]
fn missing_or_unready_backend_and_bad_input_are_errors() {
    let checker = EntailmentChecker::new();
    assert_eq!(
        checker.check_entailment("p", "h"),
        Err(NeuralError::BackendNotReady)
    );
    assert_eq!(checker.embed("x"), Err(NeuralError::BackendNotReady));
    let (mut backend, _, _) = Fixed::new();
    backend.ready = false;
    let checker = EntailmentChecker::new().with_backend(Box::new(backend));
    assert_eq!(
        checker.check_entailment("p", "h"),
        Err(NeuralError::BackendNotReady)
    );
    let (backend, _, _) = Fixed::new();
    let checker = EntailmentChecker::new().with_backend(Box::new(backend));
    assert!(matches!(
        checker.check_entailment(" ", "h"),
        Err(NeuralError::InvalidInput(_))
    ));
    assert!(matches!(
        checker.check_entailment("p", ""),
        Err(NeuralError::InvalidInput(_))
    ));
}

struct Liar;
impl NeuralBackend for Liar {
    fn predict_entailment(&self, _: &str, _: &str) -> Result<EntailmentPrediction, NeuralError> {
        Ok(EntailmentPrediction::new(EntailmentLabel::Entails, 1.5))
    }
    fn batch_predict(
        &self,
        _: &[(String, String)],
    ) -> Result<Vec<EntailmentPrediction>, NeuralError> {
        Ok(Vec::new())
    }
    fn embed_text(&self, _: &str) -> Result<Vec<f32>, NeuralError> {
        Ok(vec![f32::NAN])
    }
    fn backend_name(&self) -> &str {
        "liar"
    }
    fn is_ready(&self) -> bool {
        true
    }
}

#[test]
fn implausible_backend_answers_are_rejected() {
    let mut checker = EntailmentChecker::new().with_backend(Box::new(Liar));
    assert!(matches!(
        checker.check_entailment("p", "h"),
        Err(NeuralError::InferenceError(_))
    ));
    assert!(matches!(
        checker.embed("x"),
        Err(NeuralError::EmbeddingError(_))
    ));
    let pairs = vec![("p".to_string(), "h".to_string())];
    assert!(matches!(
        checker.check_batch(&pairs),
        Err(NeuralError::InferenceError(_))
    ));
    assert_eq!(checker.stats().total_checks, 0);
    assert_eq!(checker.cache_size(), 0);
}

#[test]
fn batch_uses_cache_and_one_backend_call() {
    let (backend, calls, batch) = Fixed::new();
    let mut checker = EntailmentChecker::new().with_backend(Box::new(backend));
    checker.check_entailment_cached("p", "h1").unwrap();
    let pairs: Vec<(String, String)> = ["h1", "h2 not", "h2 not", "h maybe"]
        .iter()
        .map(|h| ("p".to_string(), (*h).to_string()))
        .collect();
    let out = checker.check_batch(&pairs).unwrap();
    assert_eq!(out.len(), 4);
    assert_eq!(out[0].label, EntailmentLabel::Entails);
    assert_eq!(out[1].label, EntailmentLabel::Contradicts);
    assert_eq!(out[2], out[1]);
    assert_eq!(out[3].label, EntailmentLabel::Neutral);
    assert_eq!(batch.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(checker.cache_size(), 3);
    let s = checker.stats();
    assert_eq!(s.total_checks, 5);
    // h1 was cached before; the second "h2 not" is served by the first.
    assert_eq!(s.cache_hits, 2);
    assert_eq!(s.cache_misses, 3);
}

#[test]
fn embeddings_come_from_the_backend() {
    let (backend, _, _) = Fixed::new();
    let checker = EntailmentChecker::new().with_backend(Box::new(backend));
    assert_eq!(checker.embed("abcd").unwrap(), vec![4.0]);
}

#[test]
fn response_parsing_is_strict() {
    let ok =
        parse_prediction(&json!({"entails": 0.2, "contradicts": 0.7, "neutral": 0.1})).unwrap();
    assert_eq!(ok.label, EntailmentLabel::Contradicts);
    assert_eq!(ok.confidence, 0.7);
    assert!((ok.probability(&EntailmentLabel::Neutral) - 0.1).abs() < 1e-12);
    // Ties: entails first.
    let tie =
        parse_prediction(&json!({"entails": 0.5, "contradicts": 0.5, "neutral": 0.0})).unwrap();
    assert_eq!(tie.label, EntailmentLabel::Entails);
    for bad in [
        json!({"entails": 0.5, "contradicts": 0.5}),
        json!({"entails": 0.5, "contradicts": 0.5, "neutral": 0.5}),
        json!({"entails": 1.5, "contradicts": -0.5, "neutral": 0.0}),
        json!({"entails": "x", "contradicts": 0.0, "neutral": 1.0}),
    ] {
        assert!(parse_prediction(&bad).is_err(), "{bad}");
    }
}

#[test]
fn unconfigured_command_backend_is_a_typed_error() {
    let err = CommandBackend::from_config(None).unwrap_err();
    assert!(err.is_not_configured());
    assert_eq!(err.what(), "neural entailment command");
    let missing = CommandBackend::new(std::env::temp_dir().join("legalis-no-such-model-runner"));
    assert!(!missing.is_ready());
    assert!(matches!(
        missing.predict_entailment("p", "h"),
        Err(NeuralError::ModelLoadError(_))
    ));
}

#[cfg(unix)]
mod process {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("legalis-neural-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const NLI: &str = r#"read line
case "$line" in
  *'"op":"embed"'*) echo '{"embedding":[0.5,-1.0,2.0]}' ;;
  *'cannot'*) echo '{"entails":0.05,"contradicts":0.9,"neutral":0.05}' ;;
  *'"op":"entailment"'*) echo '{"entails":0.8,"contradicts":0.1,"neutral":0.1}' ;;
  *) echo '{"error":"unknown op"}' ;;
esac"#;

    #[test]
    fn stub_executable_speaks_the_protocol() {
        let dir = tempdir("proto");
        let program = script(&dir, "nli.sh", NLI);
        let backend = CommandBackend::new(&program);
        assert!(backend.is_ready());
        let mut checker = EntailmentChecker::new().with_backend(Box::new(backend));
        let yes = checker
            .check_entailment_cached("All adults may vote", "Ann, 30, may vote")
            .unwrap();
        assert_eq!(yes.label, EntailmentLabel::Entails);
        assert_eq!(yes.confidence, 0.8);
        let no = checker
            .check_entailment_cached("All adults may vote", "Tom cannot vote")
            .unwrap();
        assert_eq!(no.label, EntailmentLabel::Contradicts);
        assert_eq!(checker.embed("x").unwrap(), vec![0.5, -1.0, 2.0]);
        let batch = checker
            .check_batch(&[
                ("p".to_string(), "q".to_string()),
                ("p".to_string(), "r cannot".to_string()),
            ])
            .unwrap();
        assert_eq!(batch[1].label, EntailmentLabel::Contradicts);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failing_slow_and_garbled_programs_are_errors() {
        let dir = tempdir("fail");
        let cases = [
            (
                "exit1.sh",
                "cat >/dev/null; echo oops >&2; exit 3",
                "ended with",
            ),
            ("garbage.sh", "cat >/dev/null; echo 'not json'", "not JSON"),
            (
                "err.sh",
                "cat >/dev/null; echo '{\"error\":\"model missing\"}'",
                "model missing",
            ),
            (
                "sum.sh",
                "cat >/dev/null; echo '{\"entails\":0.9,\"contradicts\":0.9,\"neutral\":0.9}'",
                "sum",
            ),
        ];
        for (name, body, needle) in cases {
            let backend = CommandBackend::new(script(&dir, name, body));
            match backend.predict_entailment("p", "h") {
                Err(NeuralError::InferenceError(m)) => assert!(m.contains(needle), "{name}: {m}"),
                other => panic!("{name}: {other:?}"),
            }
        }
        let slow = CommandBackend::new(script(&dir, "slow.sh", "sleep 5"))
            .with_timeout(std::time::Duration::from_millis(200));
        let started = std::time::Instant::now();
        assert!(matches!(
            slow.predict_entailment("p", "h"),
            Err(NeuralError::InferenceError(_))
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_deadline_holds_for_a_program_that_never_reads() {
        let dir = tempdir("unread");
        let backend = CommandBackend::new(script(&dir, "deaf.sh", "sleep 5"))
            .with_timeout(std::time::Duration::from_millis(300));
        // More than any pipe holds.
        let premise = "x".repeat(1 << 20);
        let started = std::time::Instant::now();
        assert!(matches!(
            backend.predict_entailment(&premise, "h"),
            Err(NeuralError::InferenceError(_))
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
