//! Tests for the LLM tool: mock HTTP returns 200 + completion; client returns parsed response.

use mmm_runtime::Tool;
use mmm_tools_llm::{LlmTool, ProviderType};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn anthropic_mock_returns_parsed_content() {
    let mock_server = MockServer::start().await;
    let body = serde_json::json!({
        "content": [{ "text": "mock completion" }]
    });
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&body))
        .mount(&mock_server)
        .await;

    let base = mock_server.uri();
    let tool = LlmTool::new(
        ProviderType::Anthropic,
        Some("test-key".to_string()),
        Some("claude-3-5-sonnet".to_string()),
        Some("You are helpful.".to_string()),
        Some(base),
        None,
    )
    .expect("create LlmTool");

    let out = tool.run("hello").await.expect("run");
    assert_eq!(out, "mock completion");
}
