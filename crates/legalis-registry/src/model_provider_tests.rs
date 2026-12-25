use super::*;
use legalis_net::test_util::{MockHttpServer, MockResponse};

fn server() -> MockHttpServer {
    MockHttpServer::start().expect("mock server")
}

fn client(family: ProviderFamily, server: &MockHttpServer, key: Option<&str>) -> HttpModelClient {
    let mut config = HttpModelConfig::new(family, server.base_url(), "test-model")
        .with_http_options(HttpClientOptions::new().no_proxy())
        .with_timeout(Duration::from_secs(10));
    if let Some(key) = key {
        config = config.with_api_key(key);
    }
    HttpModelClient::new(config).expect("client")
}

#[test]
fn missing_credentials_or_model_are_not_configured() {
    for family in [
        ProviderFamily::OpenAiCompatible,
        ProviderFamily::Anthropic,
        ProviderFamily::Cohere,
    ] {
        let err = HttpModelClient::new(HttpModelConfig::new(family, "https://x.example", "m"))
            .expect_err("needs a key");
        assert!(err.is_not_configured(), "{family:?}: {err}");
    }
    let err = HttpModelClient::new(HttpModelConfig::new(
        ProviderFamily::LocalOpenAiCompatible,
        "http://127.0.0.1:1",
        " ",
    ))
    .expect_err("needs a model");
    assert!(err.is_not_configured());
    let err = HttpModelClient::new(
        HttpModelConfig::new(ProviderFamily::OpenAiCompatible, "", "m").with_api_key("k"),
    )
    .expect_err("needs an endpoint");
    assert!(err.is_not_configured());
    // A local server needs no key.
    assert!(
        HttpModelClient::new(HttpModelConfig::new(
            ProviderFamily::LocalOpenAiCompatible,
            "http://127.0.0.1:1",
            "m"
        ))
        .is_ok()
    );
    let debug = format!(
        "{:?}",
        HttpModelConfig::new(ProviderFamily::Anthropic, "https://x", "m").with_api_key("sk-secret")
    );
    assert!(!debug.contains("sk-secret"), "{debug}");
}

#[test]
fn openai_compatible_chat_sends_the_prompt_and_returns_the_answer() {
    let server = server();
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(
            200,
            &json!({
                "model": "test-model-2026",
                "choices": [{"message": {"role": "assistant", "content": "Art. 709 applies."},
                             "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 12, "completion_tokens": 4}
            }),
        ));
    let model = client(ProviderFamily::OpenAiCompatible, &server, Some("sk-test"));
    let answer = model
        .complete(
            &CompletionRequest::new("Which article?")
                .with_system("Be brief.")
                .with_temperature(0.0),
        )
        .expect("answer");
    assert_eq!(answer.text, "Art. 709 applies.");
    assert_eq!(answer.model, "test-model-2026");
    assert_eq!(answer.finish_reason.as_deref(), Some("stop"));
    assert_eq!(
        (answer.input_tokens, answer.output_tokens),
        (Some(12), Some(4))
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.header("authorization"), Some("Bearer sk-test"));
    let body: Value = sent.json().expect("json body");
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "Which article?");
    assert_eq!(body["max_tokens"], 512);
    assert_eq!(body["temperature"], 0.0);
}

#[test]
fn local_endpoint_sends_no_authorization() {
    let server = server();
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(
            200,
            &json!({"choices": [{"message": {"content": "ok"}}]}),
        ));
    let model = client(ProviderFamily::LocalOpenAiCompatible, &server, None);
    let answer = model
        .complete(&CompletionRequest::new("hi"))
        .expect("answer");
    assert_eq!(
        answer.model, "test-model",
        "configured name when unreported"
    );
    assert!(server.requests()[0].header("authorization").is_none());
}

#[test]
fn anthropic_messages_use_its_headers_and_format() {
    let server = server();
    server.on("POST", "/v1/messages").respond(MockResponse::json(
        200,
        &json!({
            "model": "claude-test",
            "content": [{"type": "text", "text": "Part one. "}, {"type": "text", "text": "Part two."}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 9, "output_tokens": 5}
        }),
    ));
    let model = client(ProviderFamily::Anthropic, &server, Some("ak-test"));
    let answer = model
        .complete(&CompletionRequest::new("Summarise").with_system("Lawyer"))
        .expect("answer");
    assert_eq!(answer.text, "Part one. Part two.");
    assert_eq!(answer.finish_reason.as_deref(), Some("end_turn"));
    let sent = &server.requests()[0];
    assert_eq!(sent.header("x-api-key"), Some("ak-test"));
    assert_eq!(
        sent.header("anthropic-version"),
        Some(ANTHROPIC_API_VERSION)
    );
    assert!(sent.header("authorization").is_none());
    let body: Value = sent.json().expect("json");
    assert_eq!(body["system"], "Lawyer");
    assert_eq!(body["messages"].as_array().map(Vec::len), Some(1));

    let err = model.embed(&["x".to_string()]).expect_err("no embeddings");
    assert!(err.is_unsupported());
}

#[test]
fn cohere_chat_and_embed() {
    let server = server();
    server.on("POST", "/v2/chat").respond(MockResponse::json(
        200,
        &json!({
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Yes."}]},
            "finish_reason": "COMPLETE",
            "usage": {"tokens": {"input_tokens": 3, "output_tokens": 1}}
        }),
    ));
    server.on("POST", "/v2/embed").respond(MockResponse::json(
        200,
        &json!({"embeddings": {"float": [[0.1, 0.2], [0.3, 0.4]]}}),
    ));
    let model = client(ProviderFamily::Cohere, &server, Some("co-test"));
    let answer = model
        .complete(&CompletionRequest::new("Q"))
        .expect("answer");
    assert_eq!(answer.text, "Yes.");
    assert_eq!(answer.output_tokens, Some(1));
    let vectors = model
        .embed(&["a".to_string(), "b".to_string()])
        .expect("vectors");
    assert_eq!(vectors, vec![vec![0.1f32, 0.2], vec![0.3, 0.4]]);
    let embed_request = server
        .requests()
        .into_iter()
        .find(|r| r.path() == "/v2/embed")
        .expect("embed request");
    let body: Value = embed_request.json().expect("json");
    assert_eq!(body["texts"], json!(["a", "b"]));
    assert_eq!(
        embed_request.header("authorization"),
        Some("Bearer co-test")
    );
}

#[test]
fn openai_embeddings_are_reordered_by_index_and_checked() {
    let server = server();
    server.on("POST", "/v1/embeddings").respond_sequence([
        MockResponse::json(
            200,
            &json!({"data": [{"index": 1, "embedding": [2.0, 2.5]}, {"index": 0, "embedding": [1.0, 1.5]}]}),
        ),
        MockResponse::json(200, &json!({"data": [{"index": 0, "embedding": [1.0]}]})),
    ]);
    let model = client(ProviderFamily::OpenAiCompatible, &server, Some("k"));
    let texts = vec!["first".to_string(), "second".to_string()];
    let vectors = model.embed(&texts).expect("vectors");
    assert_eq!(vectors, vec![vec![1.0f32, 1.5], vec![2.0, 2.5]]);
    // One vector for two texts is an error, not a short answer.
    let err = model.embed(&texts).expect_err("count mismatch");
    assert!(matches!(err, ServiceError::Integrity(_)), "{err}");
    assert!(model.embed(&[]).is_ok_and(|v| v.is_empty()));
}

#[test]
fn malformed_and_failing_answers_are_errors() {
    let server = server();
    server.on("POST", "/v1/chat/completions").respond_sequence([
        MockResponse::json(200, &json!({"choices": []})),
        MockResponse::json(200, &json!({"choices": [{"message": {"content": null}}]})),
        MockResponse::json(200, &json!({"choices": [{"message": {"content": "  "}}]})),
        MockResponse::text(401, "unauthorized"),
        MockResponse::text(200, "not json"),
    ]);
    let model = client(ProviderFamily::OpenAiCompatible, &server, Some("k"));
    let request = CompletionRequest::new("q");
    for _ in 0..3 {
        assert!(matches!(
            model.complete(&request),
            Err(ServiceError::Integrity(_))
        ));
    }
    assert!(matches!(
        model.complete(&request),
        Err(ServiceError::Network(_))
    ));
    assert!(model.complete(&request).is_err());
    assert!(matches!(
        model.complete(&CompletionRequest::new(" ")),
        Err(ServiceError::InvalidInput(_))
    ));
    assert!(matches!(
        model.complete(&CompletionRequest::new("q").with_max_tokens(0)),
        Err(ServiceError::InvalidInput(_))
    ));
}

#[test]
fn non_finite_or_ragged_embeddings_are_refused() {
    assert!(check_vectors(&[vec![1.0], vec![1.0, 2.0]], 2).is_err());
    assert!(check_vectors(&[vec![]], 1).is_err());
    assert!(vector(&json!([1.0, "x"])).is_err());
    assert!(
        vector(&json!([1.0e300])).is_err(),
        "overflows f32 to infinity"
    );
    assert!(parse_openai_embeddings(&json!({"data": [{"index": 5, "embedding": [1.0]}]})).is_err());
}

#[tokio::test]
async fn async_calls_work_inside_a_runtime() {
    let server = server();
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(
            200,
            &json!({"choices": [{"message": {"content": "async ok"}}]}),
        ));
    let model = client(ProviderFamily::LocalOpenAiCompatible, &server, None);
    let answer = model
        .complete_async(&CompletionRequest::new("q"))
        .await
        .expect("answer");
    assert_eq!(answer.text, "async ok");
    // The sync trait method also works from inside the runtime.
    let answer = CompletionModel::complete(&model, &CompletionRequest::new("q")).expect("sync");
    assert_eq!(answer.text, "async ok");
}
