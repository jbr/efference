//! A recorded direct Anthropic Messages stream replayed through the real
//! client: the stream carries `2026-10-21` shapes (adaptive thinking and
//! `tool_use`) and the assembled message is asserted against the stream
//! itself (docs/transport.md, *The Messages API version*).

use super::*;
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};
use crate::record::project::WireTurn;
use serde_json::Value;

/// A real direct Anthropic stream (`claude-sonnet-5-5`, adaptive thinking),
/// with the message id and the tool-call id replaced by `msg_fixture` and
/// `toolu_fixture`, and the thinking signature replaced by a placeholder. The test
/// computes its expected values from this file.
const FIXTURE: &str = include_str!("sonnet_thinking_tool.sse");

/// The expected values, computed from the fixture's own `data:` lines:
/// (thinking, signature, text, tool input, output tokens).
fn expected_from_fixture() -> (String, String, String, Value, u64) {
    let mut thinking = String::new();
    let mut signature = String::new();
    let mut text = String::new();
    let mut partial_json = String::new();
    let mut output_tokens = 0u64;
    for line in FIXTURE.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match value["type"].as_str().unwrap_or_default() {
            "content_block_delta" => match value["delta"]["type"].as_str().unwrap_or_default() {
                "thinking_delta" => {
                    thinking.push_str(value["delta"]["thinking"].as_str().unwrap_or_default());
                }
                "signature_delta" => {
                    signature.push_str(value["delta"]["signature"].as_str().unwrap_or_default());
                }
                "text_delta" => text.push_str(value["delta"]["text"].as_str().unwrap_or_default()),
                "input_json_delta" => partial_json
                    .push_str(value["delta"]["partial_json"].as_str().unwrap_or_default()),
                _ => {}
            },
            "message_delta" => {
                output_tokens = value["usage"]["output_tokens"].as_u64().unwrap_or_default();
            }
            _ => {}
        }
    }
    // A fixture the parse above no longer matches would make every comparison below
    // one of empty against empty.
    assert!(!thinking.is_empty() && !text.is_empty() && output_tokens > 0);
    let input = serde_json::from_str(&partial_json).unwrap();
    (thinking, signature, text, input, output_tokens)
}

#[tokio::test]
async fn a_recorded_direct_anthropic_stream_assembles() {
    let (thinking, signature, text, input, output_tokens) = expected_from_fixture();
    let upstream = ScriptedUpstream::answering([Canned::stream(FIXTURE)]);
    let client = Client::new(
        upstream.endpoint(Provider::Anthropic, "/v1/messages"),
        "claude-sonnet-5-5",
        "sys",
    );
    let completion = client
        .complete(&[WireTurn::text("hello")], &[], ToolChoice::auto(), |_| {})
        .await
        .expect("the recorded stream assembles");

    let blocks = completion.assistant_output().messages().unwrap();
    assert_eq!(blocks.len(), 3);

    let MessagesOutputBlock::Thinking {
        text: assembled_thinking,
        signature: assembled_signature,
    } = &blocks[0]
    else {
        panic!("the first block is the thinking block: {:?}", blocks[0]);
    };
    assert_eq!(assembled_thinking, &thinking);
    assert_eq!(assembled_signature, &signature);
    assert!(!assembled_signature.is_empty());

    let MessagesOutputBlock::Text(assembled_text) = &blocks[1] else {
        panic!("the second block is the text block: {:?}", blocks[1]);
    };
    assert_eq!(assembled_text, &text);

    let expected_call = ToolCall::new("lookup", "toolu_fixture", input);
    let MessagesOutputBlock::ToolUse(assembled_call) = &blocks[2] else {
        panic!("the third block is the tool_use block: {:?}", blocks[2]);
    };
    assert_eq!(assembled_call, &expected_call);

    let finish = completion.finish.as_ref().unwrap();
    assert_eq!(finish.reason, FinishReason::ToolCalls);
    assert_eq!(finish.raw, "tool_use");
    assert_eq!(completion.usage.output_tokens, output_tokens);
    assert!(completion.upstream_failure().is_none());
}
