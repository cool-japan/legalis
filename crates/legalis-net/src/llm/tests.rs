use proptest::prelude::*;

use super::*;

const FAMILIES: [Family; 4] = [
    Family::OpenAi,
    Family::OpenAiCompatible,
    Family::Anthropic,
    Family::Cohere,
];

fn openai(choice: Value) -> Result<ChatAnswer, MalformedAnswer> {
    ChatAnswer::read(Family::OpenAi, &json!({ "choices": [choice] }))
}

#[test]
fn requests_have_the_form_of_the_family() {
    let mut chat = ChatRequest::new("m", "question", 64);
    chat.system = Some("rules".into());
    chat.temperature = Some(0.7);
    chat.top_p = Some(0.9);
    chat.token_probabilities = true;
    let ask = |family: Family| {
        let url = format!("https://models.example{}", family.chat_path());
        let request = chat.to_request(family, &url, Some("key-1")).unwrap();
        let body: Value = serde_json::from_slice(request.body_bytes()).unwrap();
        (request, body)
    };
    let with_system = json!([
        {"role": "system", "content": "rules"},
        {"role": "user", "content": "question"},
    ]);
    for (family, limit) in [
        (Family::OpenAi, "max_completion_tokens"),
        (Family::OpenAiCompatible, "max_tokens"),
    ] {
        let (request, body) = ask(family);
        assert_eq!(request.url(), "https://models.example/v1/chat/completions");
        assert_eq!(request.headers().get("authorization"), Some("Bearer key-1"));
        assert_eq!(
            body,
            json!({"model": "m", "messages": with_system, limit: 64,
                   "temperature": 0.7, "top_p": 0.9, "logprobs": true})
        );
    }
    let (request, body) = ask(Family::Anthropic);
    assert_eq!(request.url(), "https://models.example/v1/messages");
    assert_eq!(request.headers().get("x-api-key"), Some("key-1"));
    assert_eq!(request.headers().get("authorization"), None);
    assert_eq!(
        request.headers().get("anthropic-version"),
        Some(ANTHROPIC_VERSION)
    );
    assert_eq!(
        body,
        json!({"model": "m", "system": "rules", "max_tokens": 64, "temperature": 0.7,
               "top_p": 0.9, "messages": [{"role": "user", "content": "question"}]})
    );
    let (request, body) = ask(Family::Cohere);
    assert_eq!(request.url(), "https://models.example/v2/chat");
    assert_eq!(
        body,
        json!({"model": "m", "messages": with_system, "max_tokens": 64,
               "temperature": 0.7, "p": 0.9})
    );
    // The key stays out of what is written to a log.
    assert!(!format!("{request:?}").contains("key-1"));
}

#[test]
fn answers_are_read() {
    let answer = ChatAnswer::read(
        Family::OpenAi,
        &json!({
            "model": "m-1",
            "choices": [{
                "message": {"content": "yes", "refusal": null},
                "finish_reason": "stop",
                "logprobs": {"content": [{"logprob": -1.0}, {"logprob": -3.0}]},
            }],
            "usage": {"prompt_tokens": 5, "completion_tokens": 2},
        }),
    )
    .unwrap();
    assert_eq!(answer.text.as_deref(), Some("yes"));
    assert_eq!(answer.finish, Finish::Complete);
    assert_eq!(answer.model.as_deref(), Some("m-1"));
    assert_eq!(
        (answer.input_tokens, answer.output_tokens),
        (Some(5), Some(2))
    );
    let probability = answer.token_probability.unwrap();
    assert!((probability - (-2.0_f64).exp()).abs() < 1e-12);

    let answer = ChatAnswer::read(
        Family::Anthropic,
        &json!({
            "content": [
                {"type": "text", "text": "a"}, {"type": "thinking", "thinking": "?"},
                {"type": "text", "text": "b"},
            ],
            "stop_reason": "max_tokens", "usage": {"input_tokens": 1, "output_tokens": 9},
        }),
    )
    .unwrap();
    assert_eq!(answer.text.as_deref(), Some("ab"));
    assert_eq!(answer.finish, Finish::Length);
    assert_eq!(answer.output_tokens, Some(9));

    let answer = ChatAnswer::read(
        Family::Cohere,
        &json!({
            "message": {"content": [{"type": "text", "text": "c"}]},
            "finish_reason": "COMPLETE",
            "usage": {"tokens": {"input_tokens": 3, "output_tokens": 4}},
        }),
    )
    .unwrap();
    assert_eq!(answer.text.as_deref(), Some("c"));
    assert_eq!(answer.finish, Finish::Complete);
    assert_eq!(answer.input_tokens, Some(3));
}

#[test]
fn what_an_answer_does_not_say_is_not_made_up() {
    let silent = openai(json!({"message": {"content": null}})).unwrap();
    assert_eq!((silent.text, silent.finish), (None, Finish::Unknown));
    assert_eq!(silent.token_probability, None);
    let refused = json!({"message": {"refusal": "no"}, "finish_reason": "stop"});
    assert_eq!(openai(refused).unwrap().finish, Finish::Refused);
    let tools = json!({"message": {}, "finish_reason": "tool_calls"});
    assert_eq!(openai(tools).unwrap().finish, Finish::Other);
    // One token without a probability, or with one above 1.
    for tokens in [
        json!([{"logprob": -1.0}, {}]),
        json!([{"logprob": 0.5}]),
        json!([]),
    ] {
        let choice = json!({"message": {"content": "x"}, "logprobs": {"content": tokens}});
        assert_eq!(openai(choice).unwrap().token_probability, None);
    }
    for family in FAMILIES {
        for response in [
            json!({}),
            json!([]),
            json!({"choices": []}),
            json!({"choices": [1]}),
        ] {
            assert!(ChatAnswer::read(family, &response).is_err(), "{family:?}");
        }
    }
}

proptest! {
    /// Any change of a valid response is read or refused, never a panic, and
    /// a probability is always one.
    #[test]
    fn changed_responses_are_handled(at in 0_usize..400, byte in any::<u8>(), family in 0_usize..4) {
        let mut text = json!({
            "content": [{"type": "text", "text": "a"}], "stop_reason": "end_turn",
            "message": {"content": [{"type": "text", "text": "a"}]}, "finish_reason": "COMPLETE",
            "choices": [{"message": {"content": "a"}, "finish_reason": "stop",
                         "logprobs": {"content": [{"logprob": -1.5}, {"logprob": -0.5}]}}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 2},
        })
        .to_string()
        .into_bytes();
        let at = at % text.len();
        text[at] = byte;
        if let Ok(response) = serde_json::from_slice(&text)
            && let Ok(answer) = ChatAnswer::read(FAMILIES[family], &response)
            && let Some(probability) = answer.token_probability
        {
            prop_assert!((0.0..=1.0).contains(&probability));
        }
    }
}
