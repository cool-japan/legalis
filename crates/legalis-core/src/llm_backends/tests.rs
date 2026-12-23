//! Tests against legalis-net's in-process mock HTTP server.

use super::*;
use crate::finetuned_llm::{FineTunedLlmManager, LegalLlmConfig};
use crate::llm_interpretation::LlmInterpreter;
use legalis_net::test_util::{MockHttpServer, MockResponse};

fn completion(text: &str, logprobs: Option<&[f64]>) -> serde_json::Value {
    let mut choice = serde_json::json!({
        "index": 0,
        "message": { "role": "assistant", "content": text },
        "finish_reason": "stop",
    });
    if let (Some(lp), Some(map)) = (logprobs, choice.as_object_mut()) {
        let tokens: Vec<serde_json::Value> = lp
            .iter()
            .map(|l| serde_json::json!({ "token": "t", "logprob": l }))
            .collect();
        map.insert("logprobs".into(), serde_json::json!({ "content": tokens }));
    }
    serde_json::json!({
        "id": "cmpl-1",
        "model": "legal-ft-1",
        "choices": [choice],
        "usage": { "prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15 },
    })
}

fn backend(server: &MockHttpServer) -> Result<OpenAiCompatibleBackend, Box<dyn std::error::Error>> {
    let http = HttpClient::new(&server.client_options())?;
    let config = OpenAiCompatibleConfig::new(server.url("/v1"), "legal-ft-1")
        .api_key("sk-test")
        .pricing(Pricing {
            usd_per_million_prompt_tokens: 2.0,
            usd_per_million_completion_tokens: 8.0,
        });
    Ok(OpenAiCompatibleBackend::new(http, config)?)
}

#[test]
fn sends_a_chat_completion_and_reads_the_answer() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockHttpServer::start()?;
    // ln(0.5) and ln(0.125): geometric mean probability 0.25.
    let lp = [0.5f64.ln(), 0.125f64.ln()];
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(200, &completion("Yes.", Some(&lp))));
    let mut b = backend(&server)?;
    let r = b.generate("Is a verbal contract binding?", 64)?;
    assert_eq!(r.text, "Yes.");
    assert!((r.confidence - 0.25).abs() < 1e-12);
    assert_eq!((r.prompt_tokens, r.completion_tokens), (12, 3));
    assert_eq!(
        r.metadata.get("confidence_source").map(String::as_str),
        Some("token_logprobs")
    );
    // (12 * 2 + 3 * 8) / 1e6 dollars.
    assert!((b.estimate_cost(12, 3) - 48e-6).abs() < 1e-18);
    let req = &server.requests()[0];
    assert_eq!(req.header("authorization"), Some("Bearer sk-test"));
    let body: serde_json::Value = req.json()?;
    assert_eq!(body["model"], "legal-ft-1");
    assert_eq!(body["max_tokens"], 64);
    assert_eq!(
        body["messages"][0]["content"],
        "Is a verbal contract binding?"
    );
    assert_eq!(body["logprobs"], true);
    Ok(())
}

#[test]
fn the_interpreter_caches_real_responses() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(200, &completion("Interpretation", None)));
    let mut interp = LlmInterpreter::new().with_backend(Box::new(backend(&server)?));
    let a = interp.query("q", 10)?;
    let b = interp.query("q", 10)?;
    assert_eq!(a.text, b.text);
    assert_eq!(server.request_count(), 1);
    // No log-probabilities: no confidence is claimed.
    assert_eq!(a.confidence, 0.0);
    assert_eq!(
        a.metadata.get("confidence_source").map(String::as_str),
        Some("unavailable")
    );
    Ok(())
}

#[test]
fn statuses_map_to_typed_errors_and_post_is_not_retried() -> Result<(), Box<dyn std::error::Error>>
{
    for (status, expected) in [
        (401, LlmError::AuthenticationFailed),
        (429, LlmError::RateLimitExceeded),
    ] {
        let server = MockHttpServer::start()?;
        server
            .on("POST", "/v1/chat/completions")
            .respond(MockResponse::text(status, "no"));
        let got = backend(&server)?.generate("q", 5);
        assert_eq!(got.err(), Some(expected));
        assert_eq!(server.request_count(), 1);
    }
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(
            200,
            &serde_json::json!({ "choices": [] }),
        ));
    assert!(matches!(
        backend(&server)?.generate("q", 5),
        Err(LlmError::ParsingError(_))
    ));
    Ok(())
}

#[test]
fn missing_settings_and_async_contexts_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockHttpServer::start()?;
    let http = HttpClient::new(&server.client_options())?;
    let empty = OpenAiCompatibleBackend::new(http.clone(), OpenAiCompatibleConfig::new("", "m"));
    assert!(matches!(empty, Err(LlmSetupError::Backend(e)) if e.is_not_configured()));
    let no_model = OpenAiCompatibleBackend::new(http, OpenAiCompatibleConfig::new("http://x", " "));
    assert!(matches!(no_model, Err(LlmSetupError::Backend(_))));
    let mut b = backend(&server)?;
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let inside = rt.block_on(async { b.generate("q", 5) });
    assert!(matches!(inside, Err(LlmError::InvalidRequest(_))));
    assert_eq!(server.request_count(), 0);
    Ok(())
}

#[test]
fn the_fine_tuned_manager_runs_its_model_over_http() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(
            200,
            &completion("Clause 4 applies.", None),
        ));
    let config = LegalLlmConfig {
        model_path: "ft:legal-contracts-2026".to_string(),
        temperature: 0.25,
        ..LegalLlmConfig::default()
    };
    let http = HttpClient::new(&server.client_options())?;
    let mut manager =
        FineTunedLlmManager::new(config).with_openai_compatible(http, &server.url("/v1"), None)?;
    let r = manager.generate("Which clause applies?", 32)?;
    assert_eq!(r.text, "Clause 4 applies.");
    assert_eq!(manager.inference_count(), 1);
    let body: serde_json::Value = server.requests()[0].json()?;
    assert_eq!(body["model"], "ft:legal-contracts-2026");
    assert_eq!(body["temperature"], 0.25);
    assert_eq!(
        body["top_p"].as_f64().map(|p| (p - 0.9).abs() < 1e-6),
        Some(true)
    );
    Ok(())
}

#[test]
fn a_backend_can_be_dropped_inside_async_code() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/v1/chat/completions")
        .respond(MockResponse::json(200, &completion("ok", None)));
    let mut b = backend(&server)?;
    // The blocking call creates the back end's own runtime ...
    assert!(b.generate("q", 5).is_ok());
    // ... and dropping it in another runtime does not panic.
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    rt.block_on(async move { drop(b) });
    Ok(())
}
