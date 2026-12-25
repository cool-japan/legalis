//! Engine-level tests of the AI features: real model calls against
//! legalis-net's mock HTTP server, local command models, learned tags,
//! corpus associations and duplicate detection.

use super::*;
use crate::model_provider::{Completion, HttpModelClient, HttpModelConfig, ProviderFamily};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_net::http::HttpClientOptions;
use legalis_net::test_util::{MockHttpServer, MockResponse};
use serde_json::{Value, json};
use std::time::Duration;

fn statute(id: &str, title: &str, effect: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, title, Effect::new(EffectType::Grant, effect)),
        "DE",
    )
}

fn client(family: ProviderFamily, server: &MockHttpServer) -> Arc<HttpModelClient> {
    let mut config = HttpModelConfig::new(family, server.base_url(), "test-model")
        .with_http_options(HttpClientOptions::new().no_proxy())
        .with_timeout(Duration::from_secs(10));
    if family.needs_api_key() {
        config = config.with_api_key("test-key");
    }
    Arc::new(HttpModelClient::new(config).expect("client"))
}

fn openai_answer(text: &str) -> MockResponse {
    MockResponse::json(
        200,
        &json!({"model": "served-model", "choices": [{"message": {"content": text}}]}),
    )
}

#[test]
fn model_summaries_go_to_the_provider_and_report_coverage() {
    let entry = statute(
        "CB-1",
        "Child Benefit Act",
        "monthly child benefit for parents",
    );
    let answers = [
        (ProviderFamily::OpenAiCompatible, "/v1/chat/completions"),
        (ProviderFamily::Anthropic, "/v1/messages"),
        (ProviderFamily::Cohere, "/v2/chat"),
    ];
    for (family, path) in answers {
        let server = MockHttpServer::start().expect("server");
        let text = "Parents receive a monthly child benefit.";
        let response = match family {
            ProviderFamily::Anthropic => MockResponse::json(
                200,
                &json!({"model": "served-model", "content": [{"type": "text", "text": text}]}),
            ),
            ProviderFamily::Cohere => MockResponse::json(
                200,
                &json!({"model": "served-model",
                        "message": {"content": [{"type": "text", "text": text}]}}),
            ),
            _ => openai_answer(text),
        };
        server.on("POST", path).respond(response);
        let mut engine = SummarizationEngine::new(AiConfig {
            max_tokens: 77,
            ..AiConfig::default()
        })
        .with_completion_model(client(family, &server));
        let summary = engine
            .summarize(&entry, SummaryLength::Brief)
            .expect("summary");
        assert_eq!(summary.summary, text, "{family:?}");
        assert_eq!(summary.model_used, "served-model");
        // Source words: child benefit act grant monthly child benefit for
        // parents -> {child, benefit, act, grant, monthly, for, parents} = 7;
        // the answer contains parents, monthly, child, benefit = 4.
        assert!(
            (summary.confidence - 4.0 / 7.0).abs() < 1e-6,
            "{}",
            summary.confidence
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        let body: Value = requests[0].json().expect("json");
        let sent = body.to_string();
        assert!(sent.contains("monthly child benefit for parents"), "{sent}");
        assert!(sent.contains("one or two sentences"), "{sent}");
        assert_eq!(body["max_tokens"], 77);
        // Cached: a second call does not reach the server.
        engine
            .summarize(&entry, SummaryLength::Brief)
            .expect("cached");
        assert_eq!(server.requests().len(), 1);
        // An edited statute is not served the cached summary.
        let mut edited = entry.clone();
        edited.statute.effect.description = "abolished".into();
        engine
            .summarize(&edited, SummaryLength::Brief)
            .expect("fresh summary");
        assert_eq!(server.requests().len(), 2);
    }
}

#[test]
fn missing_keys_and_models_are_typed_errors() {
    let entry = statute("T1", "Income Tax Act", "deduction");
    for provider in [
        AiProvider::OpenAI {
            api_key: String::new(),
            model: "gpt".into(),
        },
        AiProvider::Anthropic {
            api_key: "k".into(),
            model: " ".into(),
        },
        AiProvider::Cohere {
            api_key: String::new(),
            model: "c".into(),
        },
        AiProvider::Local {
            model_path: String::new(),
        },
        AiProvider::Local {
            model_path: std::env::temp_dir()
                .join("legalis-registry-no-such-model.gguf")
                .display()
                .to_string(),
        },
        AiProvider::Local {
            model_path: "http://127.0.0.1:9".into(),
        },
    ] {
        let config = AiConfig {
            provider: provider.clone(),
            ..AiConfig::default()
        };
        let err = SummarizationEngine::new(config.clone())
            .summarize(&entry, SummaryLength::Brief)
            .expect_err("no canned summary");
        assert!(err.is_not_configured(), "{provider:?}: {err}");
        let err = TagClassifier::new(config.clone())
            .with_known_tags(vec!["taxation".into()])
            .suggest_tags(&entry)
            .expect_err("no tags");
        assert!(err.is_not_configured(), "{provider:?}: {err}");
        let err = QueryExpander::new(config)
            .expand("tax")
            .expect_err("no terms");
        assert!(err.is_not_configured(), "{provider:?}: {err}");
    }
}

#[test]
fn model_weights_without_a_runtime_are_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let weights = dir.path().join("model.gguf");
    std::fs::write(&weights, b"GGUF\x03\x00\x00\x00").expect("write");
    let err = SummarizationEngine::new(AiConfig {
        provider: AiProvider::Local {
            model_path: weights.display().to_string(),
        },
        ..AiConfig::default()
    })
    .summarize(&statute("T", "Tax Act", "x"), SummaryLength::Brief)
    .expect_err("no inference engine");
    assert!(err.is_unsupported(), "{err}");
    assert!(!err.is_not_configured());
}

#[test]
fn a_local_server_is_reached_with_its_model_name() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/v1/chat/completions")
        .respond(openai_answer("Grants a deduction."));
    let model = models::open_local_model(&format!("{}#llama-local", server.base_url()))
        .expect("local server model");
    let answer = model
        .complete(&CompletionRequest::new("q"))
        .expect("answer");
    assert_eq!(answer.text, "Grants a deduction.");
    let body: Value = server.requests()[0].json().expect("json");
    assert_eq!(body["model"], "llama-local");
    assert!(server.requests()[0].header("authorization").is_none());
}

#[cfg(unix)]
fn stub_program(dir: &std::path::Path, name: &str, script: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write stub");
    let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("chmod");
    path
}

#[cfg(unix)]
#[test]
fn a_local_command_model_answers_through_its_protocol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let request_copy = dir.path().join("request.json");
    let good = stub_program(
        dir.path(),
        "model.sh",
        &format!(
            "cat > '{}'\nprintf '{{\"text\":\"Parents receive a monthly benefit.\",\"model\":\"stub-7b\"}}'",
            request_copy.display()
        ),
    );
    let mut engine = SummarizationEngine::new(AiConfig {
        provider: AiProvider::Local {
            model_path: good.display().to_string(),
        },
        ..AiConfig::default()
    });
    let entry = statute(
        "CB",
        "Child Benefit Act",
        "monthly child benefit for parents",
    );
    let summary = engine
        .summarize(&entry, SummaryLength::Standard)
        .expect("summary");
    assert_eq!(summary.summary, "Parents receive a monthly benefit.");
    assert_eq!(summary.model_used, "stub-7b");
    let sent: Value =
        serde_json::from_slice(&std::fs::read(&request_copy).expect("request")).expect("json");
    assert_eq!(sent["op"], "complete");
    assert!(
        sent["prompt"]
            .as_str()
            .is_some_and(|p| p.contains("three to five"))
    );

    for (name, script) in [
        ("fails.sh", "echo broken >&2; exit 3"),
        ("error.sh", "printf '{\"error\":\"out of memory\"}'"),
        ("empty.sh", "printf '{\"text\":\"  \"}'"),
        ("garbage.sh", "printf 'not json'"),
    ] {
        let program = stub_program(dir.path(), name, script);
        let result = LocalCommandModelProbe::run(&program);
        assert!(result.is_err(), "{name}: {result:?}");
    }
    let slow = stub_program(dir.path(), "slow.sh", "sleep 5");
    let model = models::LocalCommandModel::new(slow).with_timeout(Duration::from_millis(200));
    assert!(model.complete(&CompletionRequest::new("q")).is_err());
}

#[cfg(unix)]
struct LocalCommandModelProbe;

#[cfg(unix)]
impl LocalCommandModelProbe {
    fn run(program: &std::path::Path) -> crate::ServiceResult<Completion> {
        models::LocalCommandModel::new(program)
            .with_timeout(Duration::from_secs(10))
            .complete(&CompletionRequest::new("q"))
    }
}

fn corpus() -> Vec<StatuteEntry> {
    let rows: &[(&str, &str, &str, &str)] = &[
        (
            "t1",
            "Income Tax Act",
            "income tax on wages and salaries",
            "taxation",
        ),
        (
            "t2",
            "Corporate Tax Act",
            "corporate income tax rate for companies",
            "taxation",
        ),
        (
            "t3",
            "Value Added Tax Act",
            "tax on the sale of goods and services",
            "taxation",
        ),
        (
            "t4",
            "Property Tax Law",
            "annual tax on land and buildings",
            "taxation",
        ),
        (
            "t5",
            "Tax Procedure Code",
            "tax returns assessment and tax audits",
            "taxation",
        ),
        (
            "t6",
            "Inheritance Tax Act",
            "tax on estates and inherited wealth",
            "taxation",
        ),
        (
            "t7",
            "Excise Duty Act",
            "excise tax on fuel tobacco and alcohol",
            "taxation",
        ),
        (
            "t8",
            "Payroll Tax Act",
            "employer tax on wages paid",
            "taxation",
        ),
        (
            "e1",
            "School Education Act",
            "compulsory school attendance for children",
            "education",
        ),
        (
            "e2",
            "Higher Education Act",
            "universities degrees and students",
            "education",
        ),
        (
            "e3",
            "Teacher Training Act",
            "training and certification of school teachers",
            "education",
        ),
        (
            "e4",
            "Student Loans Act",
            "loans for university students",
            "education",
        ),
        (
            "e5",
            "Curriculum Act",
            "national curriculum for school pupils",
            "education",
        ),
        (
            "e6",
            "Vocational Education Act",
            "apprenticeships and vocational school training",
            "education",
        ),
        (
            "e7",
            "Early Childhood Act",
            "kindergarten places for young children",
            "education",
        ),
        (
            "e8",
            "Adult Learning Act",
            "evening classes and adult students",
            "education",
        ),
        (
            "h1",
            "Hospital Act",
            "hospital care for patients",
            "healthcare",
        ),
        (
            "h2",
            "Health Insurance Act",
            "statutory health insurance for patients",
            "healthcare",
        ),
        (
            "h3",
            "Medicines Act",
            "approval of medicines and drugs for patients",
            "healthcare",
        ),
        (
            "h4",
            "Public Health Act",
            "vaccination and disease control",
            "healthcare",
        ),
        (
            "h5",
            "Nursing Care Act",
            "long term nursing care for elderly patients",
            "healthcare",
        ),
        (
            "h6",
            "Medical Devices Act",
            "safety of medical devices in hospital care",
            "healthcare",
        ),
        (
            "h7",
            "Mental Health Act",
            "treatment of mental illness by doctors",
            "healthcare",
        ),
        (
            "h8",
            "Doctors Act",
            "licensing of doctors and medical practice",
            "healthcare",
        ),
    ];
    rows.iter()
        .map(|(id, title, effect, tag)| {
            let mut entry = statute(id, title, effect);
            entry.tags = vec![tag.to_string()];
            entry
        })
        .collect()
}

#[test]
fn learned_tags_classify_held_out_statutes() {
    // Train on the first six of each topic, test on the last two.
    let all = corpus();
    let (train, test): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|e| !matches!(e.statute.id.chars().last(), Some('7') | Some('8')));
    assert_eq!((train.len(), test.len()), (18, 6));
    let classifier = TagClassifier::new(AiConfig::default())
        .with_training_set(&train)
        .expect("trained");
    let mut correct = 0;
    for entry in &test {
        let mut unlabelled = entry.clone();
        unlabelled.tags.clear();
        let best = classifier
            .suggest_tags(&unlabelled)
            .expect("tags")
            .into_iter()
            .filter(|t| !t.reasoning.starts_with("metadata"))
            .max_by(|a, b| a.confidence.0.total_cmp(&b.confidence.0));
        if best.is_some_and(|t| t.tag == entry.tags[0]) {
            correct += 1;
        }
    }
    assert!(correct >= 5, "held-out accuracy {correct}/6");
    // Restricting the known tags restricts what is learned.
    let restricted = TagClassifier::new(AiConfig::default())
        .with_known_tags(vec!["healthcare".into()])
        .with_training_set(&train)
        .expect("trained");
    let tags: Vec<_> = restricted
        .learned_model()
        .map(|m| m.tags().map(str::to_string).collect())
        .unwrap_or_default();
    assert_eq!(tags, vec!["healthcare"]);
    assert!(
        TagClassifier::new(AiConfig::default())
            .train(&[statute("x", "Untagged Act", "nothing")])
            .is_err()
    );
}

#[test]
fn zero_shot_tags_keep_only_known_tags_and_stated_probabilities() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/v1/chat/completions")
        .respond(openai_answer(
            "Sure: {\"taxation\": 0.92, \"invented\": 0.99, \"education\": 7}",
        ));
    let classifier = TagClassifier::new(AiConfig::default())
        .with_known_tags(vec!["taxation".into(), "education".into()])
        .with_completion_model(client(ProviderFamily::OpenAiCompatible, &server));
    let tags = classifier
        .suggest_tags(&statute("T", "Income Tax Act", "tax on wages"))
        .expect("tags");
    let learned: Vec<_> = tags
        .iter()
        .filter(|t| !t.reasoning.starts_with("metadata"))
        .collect();
    assert_eq!(learned.len(), 1, "{tags:?}");
    assert_eq!(learned[0].tag, "taxation");
    assert!((learned[0].confidence.0 - 0.92).abs() < 1e-6);
    let body: Value = server.requests()[0].json().expect("json");
    assert!(body.to_string().contains("tax on wages"));

    let without_tags = TagClassifier::new(AiConfig::default())
        .with_completion_model(client(ProviderFamily::OpenAiCompatible, &server));
    assert!(matches!(
        without_tags.suggest_tags(&statute("T", "Tax", "x")),
        Err(AiError::InvalidInput(_))
    ));
}

#[test]
fn corpus_associations_and_model_terms_expand_queries() {
    let mut expander = QueryExpander::new(AiConfig::default());
    expander.learn_from_corpus(&corpus());
    let expanded = expander.expand("patients").expect("expand");
    // The expansion is exactly the model's strongest associations.
    let model = CooccurrenceModel::from_entries(&corpus());
    let expected: Vec<String> = model
        .associations("patients", MAX_ASSOCIATIONS_PER_TERM)
        .into_iter()
        .map(|a| a.word)
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(expanded.related_concepts, expected);
    assert!(
        expanded.expanded_terms.is_empty(),
        "associations are not synonyms"
    );
    assert!(expanded.related_concepts.contains(&"care".to_string()));

    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/v1/chat/completions")
        .respond(openai_answer("[\"sick persons\", \"Patients\", \"\", 3]"));
    let with_model = QueryExpander::new(AiConfig::default())
        .with_completion_model(client(ProviderFamily::OpenAiCompatible, &server));
    let expanded = with_model.expand("patients").expect("expand");
    assert_eq!(expanded.expanded_terms, vec!["sick persons"]);
}

fn benefit_statute(id: &str, title: &str) -> StatuteEntry {
    let mut entry = statute(id, title, "monthly child benefit paid to each parent");
    entry.statute.preconditions.push(Condition::Income {
        operator: ComparisonOp::LessThan,
        value: 30_000,
    });
    entry
}

#[test]
fn duplicates_are_found_by_content() {
    let detector = DuplicateDetector::new(AiConfig::default());
    let a = benefit_statute("A", "Child Benefit Act");
    let b = benefit_statute("B", "Family Support Law");
    let found = detector
        .compare_statutes(&a, &b)
        .expect("compare")
        .expect("match");
    assert_eq!(found.duplicate_type, DuplicateType::NearExact);
    assert_eq!(found.similarity_score, 1.0);

    let copy = benefit_statute("C", "Child Benefit Act");
    let exact = detector
        .compare_statutes(&a, &copy)
        .expect("compare")
        .expect("match");
    assert_eq!(exact.duplicate_type, DuplicateType::Exact);

    // Same id, other content: not a duplicate at all.
    let other = statute(
        "A",
        "Child Benefit Act",
        "abolishes the old age pension scheme",
    );
    assert!(
        detector
            .compare_statutes(&a, &other)
            .expect("compare")
            .is_none()
    );

    // Partial: one of two units differs. Shingles of a: the 3-word windows
    // of "grant monthly child benefit paid to each parent" (6) and of the
    // income condition text; b2 keeps the effect and changes the condition.
    let mut partial = benefit_statute("D", "Other");
    partial.statute.preconditions[0] = Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 65,
    };
    let a_set = dedup::body_shingles(&a);
    let d_set = dedup::body_shingles(&partial);
    let resemblance = dedup::resemblance(&a_set, &d_set);
    assert!(resemblance > 0.2 && resemblance < 0.9, "{resemblance}");
    let lenient = DuplicateDetector::new(AiConfig::default()).with_threshold(0.2);
    let found = lenient
        .compare_statutes(&a, &partial)
        .expect("compare")
        .expect("match");
    assert_eq!(found.duplicate_type, DuplicateType::Partial);
    assert!((f64::from(found.similarity_score) - resemblance).abs() < 1e-6);
}

#[test]
fn lsh_finds_the_planted_duplicates_in_a_large_collection() {
    let topics = [
        "pension", "housing", "fishing", "aviation", "mining", "railway", "forestry", "banking",
    ];
    let mut statutes = Vec::new();
    for i in 0..300 {
        let topic = topics[i % topics.len()];
        statutes.push(statute(
            &format!("S{i}"),
            &format!("Act {i}"),
            &format!(
                "{topic} rule number {i} sets duty {} for district {} in year {}",
                i * 7,
                i * 13,
                1900 + i
            ),
        ));
    }
    // Plant two copies with new titles.
    statutes.push(StatuteEntry {
        statute: Statute {
            id: "COPY-17".into(),
            title: "Renamed".into(),
            ..statutes[17].statute.clone()
        },
        ..statutes[17].clone()
    });
    statutes.push(StatuteEntry {
        statute: Statute {
            id: "COPY-250".into(),
            ..statutes[250].statute.clone()
        },
        ..statutes[250].clone()
    });
    assert!(statutes.len() >= LSH_MIN_COLLECTION);
    let found = DuplicateDetector::new(AiConfig::default())
        .detect_duplicates(&statutes)
        .expect("detect");
    let mut pairs: Vec<(String, String, DuplicateType)> = found
        .into_iter()
        .map(|m| (m.statute_id_1, m.statute_id_2, m.duplicate_type))
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        pairs,
        vec![
            (
                "S17".to_string(),
                "COPY-17".to_string(),
                DuplicateType::NearExact
            ),
            (
                "S250".to_string(),
                "COPY-250".to_string(),
                DuplicateType::Exact
            ),
        ]
    );
}

struct TopicEmbedding;

impl EmbeddingModel for TopicEmbedding {
    fn embed(&self, texts: &[String]) -> crate::ServiceResult<Vec<Vec<f32>>> {
        // A fake model for the seam: one axis per topic word.
        Ok(texts
            .iter()
            .map(|t| {
                let t = t.to_lowercase();
                vec![
                    f32::from(u8::from(t.contains("child") || t.contains("kid"))),
                    f32::from(u8::from(t.contains("pension"))),
                ]
            })
            .collect())
    }
}

#[test]
fn semantic_matches_need_an_embedding_model() {
    let a = statute("A", "Child Benefit Act", "money for each child");
    let b = statute("B", "Kid Allowance", "families get an allowance per kid");
    let plain = DuplicateDetector::new(AiConfig::default());
    assert!(plain.compare_statutes(&a, &b).expect("compare").is_none());
    let semantic =
        DuplicateDetector::new(AiConfig::default()).with_embedding_model(Arc::new(TopicEmbedding));
    let found = semantic
        .compare_statutes(&a, &b)
        .expect("compare")
        .expect("match");
    assert_eq!(found.duplicate_type, DuplicateType::Semantic);
    let c = statute("C", "Pension Act", "old age pension");
    assert!(
        semantic
            .compare_statutes(&a, &c)
            .expect("compare")
            .is_none()
    );
    let all = semantic.detect_duplicates(&[a, b, c]).expect("detect");
    assert_eq!(all.len(), 1);
}

#[test]
fn engines_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<SummarizationEngine>();
    check::<TagClassifier>();
    check::<QueryExpander>();
    check::<DuplicateDetector>();
    check::<AiConfig>();
}
