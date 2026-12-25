use super::*;
use crate::model_provider::EmbeddingModel;
use crate::{ServiceError, ServiceResult, StatuteEntry};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::http::HttpClientOptions;
use legalis_net::test_util::{MockHttpServer, MockResponse};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn options() -> HttpClientOptions {
    HttpClientOptions::new()
        .no_proxy()
        .timeout(Duration::from_secs(10))
}

fn entry(id: &str, title: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, title, Effect::new(EffectType::Grant, "a benefit")),
        "JP",
    )
}

fn texts(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("text number {i}")).collect()
}

#[test]
fn openai_embeddings_are_sent_in_batches_and_kept_in_order() -> ServiceResult<()> {
    let server = MockHttpServer::start()?;
    server.on("POST", "/v1/embeddings").respond_sequence([
        MockResponse::json(
            200,
            &json!({"data": [{"index": 1, "embedding": [0.0, 1.0]},
                              {"index": 0, "embedding": [1.0, 0.0]}]}),
        ),
        MockResponse::json(
            200,
            &json!({"data": [{"index": 0, "embedding": [0.5, 0.5]}]}),
        ),
    ]);
    let mut config = EmbeddingConfig::openai("text-embedding-3-small".into(), "sk-test".into());
    config.batch_size = 2;
    let clock = Arc::new(
        FixedClock::from_unix_seconds(1_700_000_000)
            .ok_or_else(|| ServiceError::Internal("clock".into()))?,
    );
    let generator = EmbeddingGenerator::connect_at(config, &server.base_url(), options())?
        .with_clock(clock.clone());
    let entries = [
        entry("a", "Alpha act"),
        entry("b", "Beta act"),
        entry("c", "Gamma act"),
    ];
    let embeddings = generator.embed_entries(&entries)?;
    assert_eq!(embeddings.len(), 3);
    assert_eq!(embeddings[0].embedding.vector, vec![1.0, 0.0]);
    assert_eq!(embeddings[1].embedding.vector, vec![0.0, 1.0]);
    assert_eq!(embeddings[2].embedding.vector, vec![0.5, 0.5]);
    assert_eq!(embeddings[2].statute_id, "c");
    assert!(embeddings[0].embedded_text.contains("Alpha act"));
    assert_eq!(embeddings[0].generated_at.timestamp(), 1_700_000_000);
    assert_eq!(embeddings[0].model, "text-embedding-3-small");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "3 texts in batches of 2");
    let first: Value = requests[0].json()?;
    assert_eq!(first["model"], "text-embedding-3-small");
    assert_eq!(first["input"].as_array().map(Vec::len), Some(2));
    assert_eq!(requests[0].header("authorization"), Some("Bearer sk-test"));
    Ok(())
}

#[test]
fn cohere_and_local_endpoints_are_used() -> ServiceResult<()> {
    let server = MockHttpServer::start()?;
    server.on("POST", "/v2/embed").respond(MockResponse::json(
        200,
        &json!({"embeddings": {"float": [[0.25, 0.75]]}}),
    ));
    server
        .on("POST", "/v1/embeddings")
        .respond(MockResponse::json(
            200,
            &json!({"data": [{"index": 0, "embedding": [3.0, 4.0]}]}),
        ));
    let cohere = EmbeddingGenerator::connect_at(
        EmbeddingConfig::cohere("embed-v4.0".into(), "co-key".into()),
        &server.base_url(),
        options(),
    )?;
    assert_eq!(cohere.embed_texts(&texts(1))?[0].vector, vec![0.25, 0.75]);
    let local = EmbeddingGenerator::connect_at(
        EmbeddingConfig::local("nomic-embed-text".into()),
        &server.base_url(),
        options(),
    )?;
    assert_eq!(local.embed_texts(&texts(1))?[0].vector, vec![3.0, 4.0]);
    let local_request = server
        .requests()
        .into_iter()
        .find(|r| r.path() == "/v1/embeddings")
        .ok_or_else(|| ServiceError::Internal("no local request".into()))?;
    assert_eq!(local_request.header("authorization"), None);
    Ok(())
}

#[test]
fn missing_endpoint_key_or_model_is_not_configured() {
    let local = EmbeddingGenerator::connect(EmbeddingConfig::local("m".into()));
    assert!(local.is_err_and(|e| e.is_not_configured()));
    let custom =
        EmbeddingGenerator::connect(EmbeddingConfig::new(EmbeddingProvider::Custom, "m".into()));
    assert!(custom.is_err_and(|e| e.is_not_configured()));
    let no_key = EmbeddingGenerator::connect(EmbeddingConfig::new(
        EmbeddingProvider::OpenAI,
        "text-embedding-3-small".into(),
    ));
    assert!(no_key.is_err_and(|e| e.is_not_configured()));
    let no_model = EmbeddingGenerator::connect(EmbeddingConfig::openai(String::new(), "k".into()));
    assert!(no_model.is_err_and(|e| e.is_not_configured()));
}

/// A model that answers with the vectors it was given, one batch per call.
struct Scripted(Mutex<Vec<Vec<Vec<f32>>>>, Mutex<usize>);

impl EmbeddingModel for Scripted {
    fn embed(&self, texts: &[String]) -> ServiceResult<Vec<Vec<f32>>> {
        *crate::sync_util::lock(&self.1) += texts.len();
        let mut batches = crate::sync_util::lock(&self.0);
        if batches.is_empty() {
            return Err(ServiceError::Internal("no more batches".into()));
        }
        Ok(batches.remove(0))
    }
}

fn scripted(batches: Vec<Vec<Vec<f32>>>) -> Arc<Scripted> {
    Arc::new(Scripted(Mutex::new(batches), Mutex::new(0)))
}

#[test]
fn dimensions_must_agree_across_batches_and_with_the_expectation() -> ServiceResult<()> {
    let mut config = EmbeddingConfig::new(EmbeddingProvider::Custom, "m".into());
    config.batch_size = 1;
    let model = scripted(vec![vec![vec![1.0, 0.0]], vec![vec![1.0, 0.0, 0.0]]]);
    let generator = EmbeddingGenerator::with_model(config.clone(), model)?;
    let err = generator.embed_texts(&texts(2)).err();
    assert!(matches!(err, Some(ServiceError::Integrity(_))), "{err:?}");

    let model = scripted(vec![vec![vec![1.0, 0.0]]]);
    let generator =
        EmbeddingGenerator::with_model(config.clone(), model)?.with_expected_dimensions(3);
    assert!(matches!(
        generator.embed_texts(&texts(1)),
        Err(ServiceError::Integrity(_))
    ));

    let model = scripted(vec![vec![vec![f32::INFINITY, 0.0]]]);
    let generator = EmbeddingGenerator::with_model(config.clone(), model)?;
    assert!(generator.embed_texts(&texts(1)).is_err());

    let model = scripted(vec![vec![]]);
    let generator = EmbeddingGenerator::with_model(config, model)?;
    assert!(matches!(
        generator.embed_texts(&texts(1)),
        Err(ServiceError::Integrity(_))
    ));
    Ok(())
}

#[test]
fn texts_beyond_max_tokens_are_refused_before_sending() -> ServiceResult<()> {
    let mut config = EmbeddingConfig::new(EmbeddingProvider::Custom, "m".into());
    config.max_tokens = 3;
    let model = scripted(vec![vec![vec![1.0]]]);
    let generator = EmbeddingGenerator::with_model(config, model.clone())?;
    let long = vec!["one two three four".to_string()];
    assert!(matches!(
        generator.embed_texts(&long),
        Err(ServiceError::InvalidInput(_))
    ));
    assert!(generator.embed_texts(&[" ".to_string()]).is_err());
    assert_eq!(*crate::sync_util::lock(&model.1), 0, "nothing was sent");
    assert_eq!(
        generator.embed_texts(&["one two three".to_string()])?.len(),
        1
    );
    Ok(())
}

#[test]
fn debug_output_hides_the_api_key() -> ServiceResult<()> {
    let generator = EmbeddingGenerator::connect_at(
        EmbeddingConfig::openai("m".into(), "sk-secret-value".into()),
        "https://api.example.invalid",
        options(),
    )?;
    let text = format!("{generator:?}");
    assert!(!text.contains("sk-secret-value"), "{text}");
    Ok(())
}
