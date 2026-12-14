//! Regression tests: building any HTTP-backed provider must never panic.
//!
//! The workspace builds reqwest with `rustls-no-provider`, so a plain
//! `reqwest::Client::new()` panics ("No rustls crypto provider is
//! configured"). Every constructor below used to do exactly that.

use legalis_llm::{
    AnthropicClient, AzureOpenAiClient, CohereClient, DeepSeekClient, EmbeddingProvider,
    GeminiClient, GroqClient, HttpClientError, HuggingFaceClient, LLMProvider, LlamaCppClient,
    LocalEmbedding, MistralClient, ModerationProvider, OllamaClient, OpenAIModerationProvider,
    OpenAiClient, OpenAiEmbedding, PerplexityClient,
};

/// A loopback URL on which nothing listens: bind an ephemeral port, then
/// release it.
fn closed_local_url() -> String {
    let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener,
        Err(err) => panic!("cannot bind an ephemeral loopback port: {err}"),
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => panic!("cannot read the bound address: {err}"),
    };
    drop(listener);
    format!("http://127.0.0.1:{port}")
}

/// The request reached the network layer and failed to connect: the error
/// chain holds a reqwest connect error and no client-construction error.
fn assert_connect_error(err: &anyhow::Error) {
    assert!(
        err.chain()
            .all(|cause| cause.downcast_ref::<HttpClientError>().is_none()),
        "client construction failed instead of connecting: {err:#}"
    );
    assert!(
        err.chain().any(|cause| cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect)),
        "expected a connect error, got: {err:#}"
    );
}

fn expect_err<T>(result: anyhow::Result<T>) -> anyhow::Error {
    match result {
        Ok(_) => panic!("expected an error from a closed port"),
        Err(err) => err,
    }
}

#[test]
fn openai_client_new_does_not_panic() {
    let client = OpenAiClient::new("test-key", "gpt-4o");
    assert_eq!(client.provider_name(), "OpenAI");
}

#[test]
fn anthropic_client_new_does_not_panic() {
    let client = AnthropicClient::new("test-key", "claude-model");
    assert_eq!(client.model_name(), "claude-model");
}

#[test]
fn gemini_client_new_does_not_panic() {
    let client = GeminiClient::new("test-key", "gemini-pro");
    assert_eq!(client.model_name(), "gemini-pro");
}

#[test]
fn groq_client_new_does_not_panic() {
    let client = GroqClient::new("test-key", "llama3-8b");
    assert_eq!(client.model_name(), "llama3-8b");
}

#[test]
fn mistral_client_new_does_not_panic() {
    let client = MistralClient::new("test-key", "mistral-small");
    assert_eq!(client.model_name(), "mistral-small");
}

#[test]
fn cohere_client_new_does_not_panic() {
    let client = CohereClient::new("test-key", "command");
    assert!(client.supports_streaming());
}

#[test]
fn perplexity_client_new_does_not_panic() {
    let client = PerplexityClient::new("test-key", "sonar");
    assert!(client.supports_streaming());
}

#[test]
fn azure_client_new_does_not_panic() {
    let client = AzureOpenAiClient::new("test-key", "deployment", "https://example.invalid");
    assert_eq!(client.model_name(), "deployment");
}

#[test]
fn deepseek_client_new_does_not_panic() {
    let client = DeepSeekClient::new("test-key", "deepseek-chat");
    assert_eq!(client.model_name(), "deepseek-chat");
}

#[test]
fn huggingface_client_new_does_not_panic() {
    let client = HuggingFaceClient::new("test-key", "gpt2");
    assert_eq!(client.model_name(), "gpt2");
}

#[test]
fn ollama_client_new_does_not_panic() {
    let client = OllamaClient::new("llama3");
    assert_eq!(client.model_name(), "llama3");
}

#[test]
fn llamacpp_client_new_does_not_panic() {
    let client = LlamaCppClient::new("local-model");
    assert_eq!(client.model_name(), "local-model");
}

#[test]
fn openai_embedding_new_does_not_panic() {
    let provider = OpenAiEmbedding::new("test-key");
    assert_eq!(provider.dimensions(), 1536);
    let large = OpenAiEmbedding::with_model("test-key", "text-embedding-3-large");
    assert_eq!(large.dimensions(), 3072);
}

#[test]
fn local_embedding_new_does_not_panic() {
    let provider = LocalEmbedding::new("nomic-embed-text");
    assert_eq!(provider.dimensions(), 768);
}

#[test]
fn openai_moderation_new_does_not_panic() {
    let provider = OpenAIModerationProvider::new("test-key");
    drop(provider);
}

#[tokio::test]
async fn ollama_request_to_closed_port_is_an_error() {
    let client = OllamaClient::new("llama3").with_base_url(closed_local_url());
    assert_connect_error(&expect_err(client.generate_text("hello").await));
}

#[tokio::test]
async fn llamacpp_request_to_closed_port_is_an_error() {
    let client = LlamaCppClient::new("local-model").with_base_url(closed_local_url());
    assert_connect_error(&expect_err(client.generate_text("hello").await));
}

#[tokio::test]
async fn openai_request_to_closed_port_is_an_error() {
    let client = OpenAiClient::new("test-key", "gpt-4o").with_base_url(closed_local_url());
    assert_connect_error(&expect_err(client.generate_text("hello").await));
}

#[tokio::test]
async fn local_embedding_request_to_closed_port_is_an_error() {
    let provider = LocalEmbedding::new("nomic-embed-text").with_base_url(closed_local_url());
    assert_connect_error(&expect_err(provider.embed("hello").await));
}

#[tokio::test]
async fn openai_embedding_request_to_closed_port_is_an_error() {
    let provider = OpenAiEmbedding::new("test-key").with_base_url(closed_local_url());
    assert_connect_error(&expect_err(provider.embed("hello").await));
}

#[test]
fn moderation_trait_object_is_constructible() {
    let provider: Box<dyn ModerationProvider> = Box::new(OpenAIModerationProvider::new("k"));
    drop(provider);
}

#[test]
fn fallible_constructors_succeed() -> Result<(), HttpClientError> {
    assert_eq!(OpenAiClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(AnthropicClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(GeminiClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(GroqClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(MistralClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(CohereClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(PerplexityClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(
        AzureOpenAiClient::try_new("k", "d", "https://example.invalid")?.model_name(),
        "d"
    );
    assert_eq!(DeepSeekClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(HuggingFaceClient::try_new("k", "m")?.model_name(), "m");
    assert_eq!(OllamaClient::try_new("m")?.model_name(), "m");
    assert_eq!(LlamaCppClient::try_new("m")?.model_name(), "m");
    assert_eq!(OpenAiEmbedding::try_new("k")?.dimensions(), 1536);
    assert_eq!(
        OpenAiEmbedding::try_with_model("k", "text-embedding-3-large")?.dimensions(),
        3072
    );
    assert_eq!(LocalEmbedding::try_new("m")?.dimensions(), 768);
    drop(OpenAIModerationProvider::try_new("k")?);
    Ok(())
}
