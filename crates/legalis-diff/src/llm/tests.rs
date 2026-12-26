use super::*;
use crate::diff;
use legalis_core::llm_interpretation::LlmResponse;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_net::test_util::{MockHttpServer, MockResponse};
use serde_json::Value;
use std::sync::{Arc, Mutex};

fn aged(limit: u32) -> Statute {
    Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, limit))
}

fn change(limit: u32) -> StatuteDiff {
    diff(&aged(65), &aged(limit)).unwrap()
}

fn conflict() -> MergeConflict {
    MergeConflict {
        location: "title".to_string(),
        base_value: "Base".to_string(),
        ours_value: "Ours".to_string(),
        theirs_value: "Longer".to_string(),
    }
}

fn openai() -> LlmProvider {
    LlmProvider::OpenAI {
        api_key: "sk-1".to_string(),
        model: "gpt".to_string(),
        temperature: 0.7,
    }
}

fn anthropic() -> LlmProvider {
    LlmProvider::Anthropic {
        api_key: "sk-2".to_string(),
        model: "claude".to_string(),
    }
}

fn local() -> LlmProvider {
    LlmConfig::default().provider
}

fn analyzer(server: &MockHttpServer, provider: LlmProvider) -> LlmAnalyzer {
    LlmAnalyzer::new(LlmConfig {
        provider,
        ..LlmConfig::default()
    })
    .with_endpoint(&server.base_url())
    .unwrap()
    .with_http_options(server.client_options())
    .with_retry_policy(RetryPolicy::no_retries())
}

fn chat(text: &str) -> MockResponse {
    MockResponse::json(
        200,
        &json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}),
    )
}

fn message(text: &str) -> MockResponse {
    let content = json!([{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": text}]);
    MockResponse::json(200, &json!({"content": content, "stop_reason": "end_turn"}))
}

const CHAT: &str = "/v1/chat/completions";

#[test]
fn openai_is_asked_with_the_diff() {
    let server = MockHttpServer::start().unwrap();
    server
        .on("POST", CHAT)
        .respond(chat("{\"explanation\": \"More people.\"}"));
    let mut analyzer = analyzer(&server, openai());
    assert_eq!(analyzer.explain_diff(&change(60)).unwrap(), "More people.");
    let requests = server.requests();
    assert_eq!(requests[0].header("authorization"), Some("Bearer sk-1"));
    let body: Value = requests[0].json().unwrap();
    assert_eq!(body["model"], "gpt");
    assert_eq!(body["temperature"], 0.7);
    assert_eq!(body["max_completion_tokens"], 1000);
    assert_eq!(body.get("logprobs"), None);
    let sent: StatuteDiff =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(sent.changes[0].new_value, change(60).changes[0].new_value);
}

#[test]
fn anthropic_is_asked_with_its_own_api() {
    let server = MockHttpServer::start().unwrap();
    server
        .on("POST", "/v1/messages")
        .respond(message("```json\n{\"intent\": \"Relief.\"}\n```"));
    let mut analyzer = analyzer(&server, anthropic());
    assert_eq!(analyzer.detect_intent(&change(60)).unwrap(), "Relief.");
    let requests = server.requests();
    assert_eq!(requests[0].header("x-api-key"), Some("sk-2"));
    assert_eq!(requests[0].header("anthropic-version"), Some("2023-06-01"));
    let body: Value = requests[0].json().unwrap();
    assert_eq!(
        (&body["model"], &body["max_tokens"]),
        (&json!("claude"), &json!(1000))
    );
    assert!(body["system"].as_str().unwrap().contains("intent"));
    // It reports no probabilities, and none are invented.
    let mut asking = analyzer.with_token_probabilities(true);
    let error = asking.detect_intent(&change(50)).unwrap_err();
    assert!(error.is_unsupported(), "{error}");
}

#[test]
fn every_answer_is_the_answer_of_the_model() {
    let server = MockHttpServer::start().unwrap();
    server.on("POST", CHAT).respond_sequence([
        chat(r#"{"categories": ["Clarification", "Eligibility Change", "Clarification"]}"#),
        chat(
            r#"{"severity": 0.35, "affected_users": "medium", "migration_difficulty": "high",
                "recommendations": ["Tell them."]}"#,
        ),
        chat(r#"{"suggested_value": "Both", "reasoning": "Short."}"#),
    ]);
    let mut analyzer = analyzer(&server, local());
    assert_eq!(
        analyzer.categorize_changes(&change(60)).unwrap(),
        ["Clarification", "Eligibility Change"]
    );
    let impact = analyzer.predict_impact(&change(60)).unwrap();
    assert_eq!((impact.severity_score, impact.confidence), (0.35, 0.0));
    assert_eq!(impact.affected_users, "medium");
    assert_eq!(impact.migration_difficulty, "high");
    assert_eq!(impact.recommendations, ["Tell them."]);
    let resolution = analyzer.resolve_conflict(&conflict()).unwrap();
    assert_eq!(resolution.suggested_value, "Both");
    assert_eq!(resolution.reasoning, "Short.");
    assert_eq!(resolution.confidence, 0.0);
    assert_eq!(resolution.alternatives, ["Ours", "Longer"]);
    let requests = server.requests();
    assert_eq!(requests[0].header("authorization"), None);
    let body: Value = requests[0].json().unwrap();
    assert_eq!(body["max_tokens"], 1000);
}

#[test]
fn confidence_is_the_mean_probability_of_the_tokens() {
    let server = MockHttpServer::start().unwrap();
    let with = |tokens: Value| {
        let text = r#"{"suggested_value": "Both", "reasoning": "Short."}"#;
        let choice = json!({
            "message": {"content": text}, "finish_reason": "stop", "logprobs": {"content": tokens},
        });
        MockResponse::json(200, &json!({"choices": [choice]}))
    };
    let half = 0.5f64.ln();
    server.on("POST", CHAT).respond_sequence([
        with(json!([{"logprob": 0.0}, {"logprob": 2.0 * half}])),
        with(json!([{"logprob": half}, {}])),
    ]);
    let mut analyzer = analyzer(&server, local()).with_token_probabilities(true);
    let resolution = analyzer.resolve_conflict(&conflict()).unwrap();
    assert!((resolution.confidence - 0.5).abs() < 1e-12);
    let body: Value = server.requests()[0].json().unwrap();
    assert_eq!(body["logprobs"], true);
    analyzer.clear_cache();
    let resolution = analyzer.resolve_conflict(&conflict()).unwrap();
    assert_eq!(resolution.confidence, 0.0);
}

#[test]
fn an_answer_that_is_none_is_an_error_and_not_kept() {
    let ended = |reason: Value, text: &str| {
        let choice = json!({"message": {"content": text}, "finish_reason": reason});
        MockResponse::json(200, &json!({"choices": [choice]}))
    };
    let good = r#"{"categories": ["Clarification"]}"#;
    let server = MockHttpServer::start().unwrap();
    server.on("POST", CHAT).respond_sequence([
        ended(json!("length"), good),
        ended(json!("content_filter"), good),
        ended(Value::Null, good),
        chat(""),
        chat("Clarification"),
        chat(r#"{"categories": []}"#),
        chat(r#"{"categories": ["Something else"]}"#),
        chat(r#"{"kinds": ["Clarification"]}"#),
        MockResponse::json(200, &json!({"choices": []})),
        MockResponse::text(200, "<html>"),
        MockResponse::text(401, "who are you"),
        MockResponse::text(429, "slow down"),
        MockResponse::text(500, "oh"),
        chat(good),
    ]);
    let mut analyzer = analyzer(&server, local());
    for _ in 0..13 {
        assert!(analyzer.categorize_changes(&change(60)).is_err());
    }
    assert_eq!(
        analyzer.categorize_changes(&change(60)).unwrap(),
        ["Clarification"]
    );
    assert_eq!(server.request_count(), 14);

    let server = MockHttpServer::start().unwrap();
    let body = json!({"content": [], "stop_reason": "refusal"});
    let route = server.on("POST", "/v1/messages");
    route.respond(MockResponse::json(200, &body));
    let error = self::analyzer(&server, anthropic())
        .explain_diff(&change(60))
        .unwrap_err();
    assert!(error.to_string().contains("declined"), "{error}");
}

#[test]
fn a_severity_off_the_scale_is_refused() {
    let server = MockHttpServer::start().unwrap();
    let with = |severity: f64, users: &str| {
        let impact = json!({
            "severity": severity, "affected_users": users, "migration_difficulty": "low",
            "recommendations": [],
        });
        chat(&impact.to_string())
    };
    let answers = [with(1.5, "low"), with(-0.1, "low"), with(0.5, "12")];
    server.on("POST", CHAT).respond_sequence(answers);
    let mut analyzer = analyzer(&server, local());
    for _ in 0..3 {
        assert!(analyzer.predict_impact(&change(60)).is_err());
    }
}

#[test]
fn an_answer_is_reused_for_the_same_question_only() {
    let server = MockHttpServer::start().unwrap();
    let answers = ["first", "second"].map(|t| chat(&json!({"explanation": t}).to_string()));
    server.on("POST", CHAT).respond_sequence(answers);
    let mut analyzer = analyzer(&server, local());
    assert_eq!(analyzer.explain_diff(&change(60)).unwrap(), "first");
    assert_eq!(analyzer.explain_diff(&change(60)).unwrap(), "first");
    // The same statute, another change: 0.1.6 took one for the other.
    assert_eq!(analyzer.explain_diff(&change(70)).unwrap(), "second");
    assert_eq!(analyzer.explain_diff(&change(60)).unwrap(), "first");
    assert_eq!(server.request_count(), 2);
}

#[test]
fn nothing_is_sent_where_it_can_be_read() {
    for url in ["http://model.example", "https://u:p@model.example", ""] {
        let analyzer = LlmAnalyzer::new(LlmConfig::default());
        assert!(analyzer.with_endpoint(url).is_err(), "{url}");
    }
}

/// Answers with a fixed text and counts the questions.
struct Scripted {
    answer: Result<LlmResponse, LlmError>,
    available: bool,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl LlmBackend for Scripted {
    fn generate(&mut self, prompt: &str, _max_tokens: usize) -> Result<LlmResponse, LlmError> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        self.answer.clone()
    }

    fn backend_name(&self) -> &str {
        "scripted"
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn estimate_cost(&self, _prompt_tokens: usize, _completion_tokens: usize) -> f64 {
        0.0
    }
}

#[test]
fn any_backend_can_answer() {
    let prompts = Arc::<Mutex<Vec<String>>>::default();
    let with = |answer, available| {
        LlmAnalyzer::new(LlmConfig::default()).with_backend(Box::new(Scripted {
            answer,
            available,
            prompts: prompts.clone(),
        }))
    };
    let text = r#"{"suggested_value": "Ours", "reasoning": "Clear."}"#;
    let response = |confidence| Ok(LlmResponse::new(text.to_string(), confidence));
    let mut analyzer = with(response(0.25), true);
    for _ in 0..2 {
        let resolution = analyzer.resolve_conflict(&conflict()).unwrap();
        assert_eq!(resolution.confidence, 0.25);
        assert_eq!(resolution.alternatives, ["Longer"]);
    }
    assert_eq!(prompts.lock().unwrap().len(), 1);
    assert!(prompts.lock().unwrap()[0].contains("\"theirs_value\":\"Longer\""));

    assert!(
        with(response(7.0), true)
            .resolve_conflict(&conflict())
            .is_err()
    );
    let error = with(response(0.5), false).resolve_conflict(&conflict());
    assert!(error.is_err_and(|err| err.is_not_configured()));
    let error = with(Err(LlmError::NetworkError("cut".into())), true).resolve_conflict(&conflict());
    assert!(error.is_err_and(|err| err.is_outcome_unknown()));
    let error = with(Err(LlmError::AuthenticationFailed), true).resolve_conflict(&conflict());
    assert!(matches!(
        error,
        Err(crate::DiffError::AuthenticationFailed(_))
    ));
}

#[test]
fn an_empty_diff_needs_no_model() {
    let mut analyzer = LlmAnalyzer::new(LlmConfig::default());
    let nothing = diff(&aged(65), &aged(65)).unwrap();
    assert!(
        analyzer
            .explain_diff(&nothing)
            .unwrap()
            .contains("No changes")
    );
    assert!(
        analyzer
            .detect_intent(&nothing)
            .unwrap()
            .contains("No changes")
    );
    assert_eq!(
        analyzer.categorize_changes(&nothing).unwrap(),
        ["No Impact"]
    );
    assert_eq!(
        analyzer.predict_impact(&nothing).unwrap().severity_score,
        0.0
    );
}

#[test]
fn the_rules_say_which_way_it_goes() {
    let direction = |new: &Statute| rules::direction(&diff(&aged(65), new).unwrap());
    assert!(direction(&aged(60)).contains("widen"));
    assert!(direction(&aged(70)).contains("narrow"));
    let mut other = aged(65);
    other.title = "Act".to_string();
    assert!(direction(&other).contains("wording"));
    other.effect.effect_type = EffectType::Revoke;
    assert!(direction(&other).contains("alter"));
    let impact = rules::impact(&change(60));
    assert_eq!(impact.confidence, 0.0);
    assert_eq!(impact.affected_users, "unknown");
}

proptest::proptest! {
    /// A damaged response is an answer with text or an error.
    #[test]
    fn a_damaged_response_never_panics(at in 0usize..10_000, byte: u8, first: bool) {
        let content = json!([{"type": "text", "text": "{\"intent\": \"x\"}"}]);
        let choice = json!({
            "message": {"content": "{\"intent\": \"x\"}"}, "finish_reason": "stop",
            "logprobs": {"content": [{"logprob": -0.5}]},
        });
        let (provider, response) = if first {
            (openai(), json!({"choices": [choice]}))
        } else {
            (anthropic(), json!({"content": content, "stop_reason": "end_turn"}))
        };
        let mut bytes = response.to_string().into_bytes();
        let at = at % bytes.len();
        bytes[at] = byte;
        if let Ok(response) = serde_json::from_slice::<Value>(&bytes)
            && let Ok(answer) = client::answer(&provider, &response)
        {
            proptest::prop_assert!(!answer.text.trim().is_empty());
            proptest::prop_assert!((0.0..=1.0).contains(&answer.confidence));
            let _ = read::<Intent>(&answer.text);
        }
    }
}
