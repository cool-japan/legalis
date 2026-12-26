use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use proptest::prelude::*;

use super::*;

fn statute() -> Statute {
    Statute::new(
        "library-card",
        "Library card",
        Effect::new(EffectType::Grant, "a card"),
    )
    .with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    })
    .with_jurisdiction("JP")
}

fn text(statute: &Statute) -> String {
    JsonLdConverter::to_json_ld(statute).unwrap()
}

fn answer() -> Value {
    let statute: Value =
        serde_json::from_str(&JsonLdConverter::to_json_ld(&statute()).unwrap()).unwrap();
    json!({"statute": statute, "unexpressed": ["a fee"]})
}

fn parse(answer: &Value) -> ChainResult<Interpretation> {
    parse_interpretation(answer.to_string().as_bytes())
}

#[test]
fn an_answer_is_read() {
    let read = parse(&answer()).unwrap();
    assert_eq!(text(&read.statute), text(&statute()));
    assert_eq!(read.unexpressed, ["a fee"]);
}

#[test]
fn answers_of_another_form_are_errors() {
    let without = |key: &str| {
        let mut answer = answer();
        answer.as_object_mut().unwrap().remove(key);
        answer
    };
    let with = |key: &str, value: Value| {
        let mut answer = answer();
        answer[key] = value;
        answer
    };
    let mut unknown = answer();
    unknown["statute"]["legalis:penalty"] = json!("a fine");
    for answer in [
        without("statute"),
        without("unexpressed"),
        with("unexpressed", json!("none")),
        with("unexpressed", json!([1])),
        with("statute", json!("Library card")),
        with("statute", json!({})),
        with("confidence", json!(1)),
        with("error", json!("out of memory")),
        unknown,
        json!([]),
        json!(null),
    ] {
        assert!(parse(&answer).is_err(), "{answer}");
    }
    assert!(parse_interpretation(b"").is_err());
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    #[test]
    fn changed_answers_do_not_panic(at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let mut answer = answer().to_string().into_bytes();
        let at = at.index(answer.len());
        answer[at] = byte;
        let _ = parse_interpretation(&answer);
        answer.truncate(at);
        prop_assert!(parse_interpretation(&answer).is_err());
    }
}

fn request(description: &str) -> Request<'_> {
    Request {
        description,
        language: "en",
        model: &NLPModel::LegalBERT,
        context_aware: true,
    }
}

#[test]
fn a_program_that_is_not_there_is_not_configured() {
    let missing = std::env::temp_dir().join("legalis-chain-no-such-model");
    let error = CommandLanguageModel::new(missing)
        .interpret(&request("text"))
        .unwrap_err();
    assert!(error.is_not_configured(), "{error}");
}

#[cfg(unix)]
mod programs {
    use super::*;

    /// A model behind a shell script that the test writes.
    fn script(folder: &tempfile::TempDir, text: &str) -> CommandLanguageModel {
        let file = folder.path().join("model.sh");
        std::fs::write(&file, text).unwrap();
        CommandLanguageModel::new("/bin/sh")
            .with_arguments(vec![file.to_string_lossy().into_owned()])
            .with_timeout(Duration::from_secs(20))
    }

    #[test]
    fn a_program_receives_the_text_and_answers() {
        let folder = tempfile::tempdir().unwrap();
        let (seen, reply) = (
            folder.path().join("request.json"),
            folder.path().join("answer.json"),
        );
        std::fs::write(&reply, answer().to_string()).unwrap();
        let model = script(
            &folder,
            &format!("cat > '{}'\ncat '{}'\n", seen.display(), reply.display()),
        );
        let read = model
            .interpret(&request("Adults\nget a \"card\"."))
            .unwrap();
        assert_eq!(text(&read.statute), text(&statute()));
        let sent: Value = serde_json::from_slice(&std::fs::read(seen).unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({
                "op": "interpret",
                "text": "Adults\nget a \"card\".",
                "language": "en",
                "model": "LegalBERT",
                "contextAware": true,
            })
        );
    }

    #[test]
    fn failures_of_the_program_are_errors() {
        let folder = tempfile::tempdir().unwrap();
        for (text, part) in [
            ("echo broken >&2\nexit 3\n", "broken"),
            ("echo '{\"error\":\"no weights\"}'\n", "no weights"),
            ("echo '{}'\n", "statute"),
        ] {
            let error = script(&folder, text)
                .interpret(&request("text"))
                .unwrap_err();
            assert!(error.to_string().contains(part), "{text}: {error}");
            assert!(!error.is_not_configured());
        }
    }
}
