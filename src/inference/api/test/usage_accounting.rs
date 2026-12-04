use super::*;
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};

#[tokio::test]
async fn low_reported_usage_does_not_reject_a_successful_response() {
    let stream = concat!(
        "event: message_start\ndata: {\"message\":{\"id\":\"msg_ok\",\"model\":\"m\",",
        "\"usage\":{\"input_tokens\":10560,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\ndata: {\"index\":0,\"content_block\":",
        "{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"index\":0,\"delta\":",
        "{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_stop\ndata: {\"index\":0}\n\n",
        "event: message_stop\ndata: {}\n\n",
    );
    let upstream = ScriptedUpstream::answering([Canned::stream(stream)]);
    let client = Client::new(
        upstream.endpoint(Provider::OpenRouter, "/v1/messages"),
        "m",
        "system prompt ".repeat(4_000),
    );
    let tools = [serde_json::json!({
        "name": "receipt",
        "description": "tool description ".repeat(6_000),
        "input_schema": {"type": "object", "properties": {}}
    })];

    let completion = client
        .complete(&[], &tools, ToolChoice::auto(), |_| {})
        .await
        .expect("the stream finalizes despite the low reported count");

    assert_eq!(completion.usage.prompt_tokens(), 10_560);
    assert!(completion.terminal_failure().is_none());
    assert!(completion.upstream_failure().is_none());
    assert_eq!(completion.assistant_output().text(), ["ok"]);
}

/// `RequestUsage` sits in a recorded line and in logs, so its `Debug` names only
/// what is safe to read there: the request's id, model, counts and receipt — never
/// the issuing endpoint, which carries the credential (docs/transport.md).
#[test]
fn debugging_a_request_usage_names_no_endpoint_or_credential() {
    let endpoint = Endpoint::at(Provider::OpenRouter, "https://openrouter.ai/api/v1")
        .with_auth_value("Bearer super-secret".into());
    let usage = RequestUsage::new(Usage::default())
        .with_id("gen-debug")
        .with_issuing_endpoint(endpoint);
    let debug = format!("{usage:?}");
    assert!(debug.contains("gen-debug"), "{debug}");
    assert!(debug.contains("receipt"), "{debug}");
    assert!(
        !debug.contains("super-secret"),
        "the credential leaked: {debug}"
    );
    assert!(
        !debug.contains("openrouter.ai"),
        "the issuing endpoint leaked: {debug}"
    );
}
