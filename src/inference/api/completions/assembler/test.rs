use super::*;
use crate::record::log::ToolCall;

/// Feed a recorded SSE capture through the assembler, collecting the live view.
fn assemble(capture: &str) -> (Completion, Vec<Streamed>) {
    let mut assembler = CompletionsAssembler::new();
    let mut live = Vec::new();
    for line in capture.lines() {
        if let Some(data) = line.strip_prefix("data: ") {
            live.extend(assembler.apply(None, data).unwrap());
        }
    }
    (assembler.finish(), live)
}

fn message(completion: &Completion) -> &CompletionsMessage {
    match completion.assistant_output() {
        AssistantOutput::Completions(message) => message,
        other => panic!("not a Completions turn: {other:?}"),
    }
}

fn failure(completion: &Completion) -> Option<&UpstreamFailureRecord> {
    match &completion.assistant {
        Payload::Assistant { excluded, .. } => excluded.as_ref().and_then(|e| e.upstream()),
        _ => None,
    }
}

/// OpenRouter repeats `role`, `type`, and `format` in every fragment; they must
/// not concatenate. The signature arrives in its own fragment at the same index
/// and joins the text detail; the arguments arrive split after an empty first
/// fragment.
#[test]
fn openrouter_claude_assembles_reasoning_details_and_split_arguments() {
    let (completion, live) = assemble(include_str!("../openrouter_claude.sse"));
    let stored = message(&completion);
    let map = stored.as_map();
    assert!(map.get("role").is_none());
    let details = map["reasoning_details"].as_array().unwrap();
    assert_eq!(details.len(), 1);
    assert_eq!(details[0]["type"], "reasoning.text");
    assert_eq!(details[0]["format"], "anthropic-claude-v1");
    assert!(
        details[0]["signature"]
            .as_str()
            .unwrap()
            .starts_with("EqIH")
    );
    assert_eq!(
        details[0]["text"].as_str(),
        map["reasoning"].as_str(),
        "the detail text and the flat reasoning are the same stream"
    );
    let calls = stored.tool_calls().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id.0, "toolu_bdrk_01BngBQJT9qRCMfY7phEkZus");
    assert!(
        calls[0].input["command"]
            .as_str()
            .unwrap()
            .contains("poem.txt")
    );
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::ToolCalls)
    );
    assert_eq!(
        completion.receipt.served_by.as_deref(),
        Some("Amazon Bedrock")
    );
    assert!(completion.receipt.cost.is_some());
    assert_eq!(completion.usage.output_tokens, 335);
    assert!(failure(&completion).is_none());
    assert!(matches!(live.first(), Some(Streamed::Thinking { .. })));
    assert!(live.iter().any(|s| matches!(s, Streamed::ToolStart { .. })));
}

/// Gemini's thought signature is a `reasoning.encrypted` detail at the same
/// index as the readable one, and stays a separate element: it is what replay
/// must return intact.
#[test]
fn openrouter_gemini_keeps_the_signature_detail_separate() {
    let (completion, _) = assemble(include_str!("../openrouter_gemini.sse"));
    let stored = message(&completion);
    let details = stored.as_map()["reasoning_details"].as_array().unwrap();
    let kinds: Vec<_> = details
        .iter()
        .map(|d| d["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["reasoning.text", "reasoning.encrypted"]);
    assert_eq!(details[1]["id"], "tool_bash_NmdhJwj4jdLZLHlS0SH5");
    let calls = stored.tool_calls().unwrap();
    assert_eq!(
        calls.len(),
        1,
        "the typeless argument fragment joins its call"
    );
    assert_eq!(calls[0].id.0, "tool_bash_NmdhJwj4jdLZLHlS0SH5");
}

/// Mistral's reasoning arrives as index-less `thinking` parts, then the answer
/// as plain strings: one thinking part and one text part.
#[test]
fn mistral_thinking_parts_continue_and_the_answer_becomes_a_text_part() {
    let (completion, live) = assemble(include_str!("../mistral_reasoning.sse"));
    let stored = message(&completion);
    let parts = stored.as_map()["content"].as_array().unwrap();
    let kinds: Vec<_> = parts.iter().map(|p| p["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["thinking", "text"]);
    assert_eq!(parts[0]["closed"], true);
    assert_eq!(parts[0]["thinking"].as_array().unwrap().len(), 1);
    assert!(stored.reasoning_text()[0].starts_with("The user wants me to create"));
    assert!(stored.text()[0].contains("cat > /tmp/poem.txt"));
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::Finished)
    );
    assert!(live.iter().any(|s| matches!(s, Streamed::Thinking { .. })));
    assert!(live.iter().any(|s| matches!(s, Streamed::Text { .. })));
}

/// Reasoning and a call in one turn: the thinking part is the whole `content`,
/// and the call beside it. Mistral accepted this message replayed verbatim and
/// counted the thinking in the prompt (backlog/inbox/completions-dialect.md).
#[test]
fn mistral_thinking_beside_a_tool_call() {
    let (completion, _) = assemble(include_str!("../mistral_reasoning_tool.sse"));
    let stored = message(&completion);
    let parts = stored.as_map()["content"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["type"], "thinking");
    assert!(!stored.reasoning_text().is_empty());
    assert_eq!(stored.tool_calls().unwrap().len(), 1);
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::ToolCalls)
    );
}

/// Ollama spells reasoning as OpenRouter does, a flat `reasoning` string beside an
/// empty `content`, and sends the call whole.
#[test]
fn ollama_flat_reasoning_and_a_whole_call() {
    let (completion, _) = assemble(include_str!("../ollama_tool.sse"));
    let stored = message(&completion);
    assert!(
        stored.as_map()["reasoning"]
            .as_str()
            .unwrap()
            .starts_with("Okay")
    );
    assert_eq!(stored.tool_calls().unwrap().len(), 1);
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::ToolCalls)
    );
}

/// Two parallel calls whole in one chunk; usage is in the same chunk.
#[test]
fn mistral_parallel_calls_in_one_chunk() {
    let (completion, _) = assemble(include_str!("../mistral_tool.sse"));
    let calls = message(&completion).tool_calls().unwrap();
    assert_eq!(
        calls,
        vec![
            ToolCall::new(
                "bash",
                "8ufwVNVUd",
                serde_json::json!({"command": "ls -l /tmp"})
            ),
            ToolCall::new(
                "bash",
                "bjAcfMBPM",
                serde_json::json!({"command": "ls -l /var"})
            ),
        ]
    );
    assert_eq!(completion.usage.input_tokens, 91);
    assert_eq!(completion.usage.output_tokens, 27);
}

/// Gemini's own endpoint sends each parallel call whole in its own chunk, with no
/// `index` and the same `type`: the differing `id`s keep them three calls, each
/// with its own live slot. Only the first has the thought signature, and
/// `finish_reason` is `stop`.
#[test]
fn gemini_parallel_calls_without_index() {
    let (completion, live) = assemble(include_str!("../gemini_parallel_tool.sse"));
    let stored = message(&completion);
    let calls = stored.tool_calls().unwrap();
    assert_eq!(
        calls,
        vec![
            ToolCall::new(
                "read",
                "call_16012398369532302391",
                serde_json::json!({"paths": ["CHANGELOG.md"]})
            ),
            ToolCall::new(
                "search",
                "call_16012398369532304716",
                serde_json::json!({"pattern": "TODO"})
            ),
            ToolCall::new(
                "bash",
                "call_16012398369532303499",
                serde_json::json!({"command": "git status"})
            ),
        ]
    );
    let raw = stored.as_map()["tool_calls"].as_array().unwrap();
    assert!(raw[0]["extra_content"]["google"]["thought_signature"].is_string());
    assert!(raw[1].get("extra_content").is_none());
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::ToolCalls)
    );
    assert!(failure(&completion).is_none());
    let starts: Vec<_> = live
        .iter()
        .filter_map(|s| match s {
            Streamed::ToolStart { index, name, .. } => Some((*index, name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            (TOOL_BASE, "read"),
            (TOOL_BASE + 1, "search"),
            (TOOL_BASE + 2, "bash")
        ]
    );
}

#[test]
fn mistral_plain_text() {
    let (completion, live) = assemble(include_str!("../mistral_text.sse"));
    let stored = message(&completion);
    assert_eq!(stored.text(), vec!["Hello there! How are you?"]);
    assert_eq!(
        serde_json::to_value(stored).unwrap(),
        serde_json::json!({"content": "Hello there! How are you?"})
    );
    assert_eq!(live.len(), 4);
}

/// DeepSeek's `reasoning_content` arrives beside `"content": null`, which must
/// not erase the answer.
#[test]
fn deepseek_reasoning_content_and_nulls() {
    let (completion, _) = assemble(include_str!("../deepseek_flash_tool.sse"));
    let stored = message(&completion);
    let map = stored.as_map();
    assert!(
        map["reasoning_content"]
            .as_str()
            .unwrap()
            .starts_with("The user wants")
    );
    assert!(map["content"].as_str().unwrap().starts_with("I'll compose"));
    assert_eq!(stored.tool_calls().unwrap().len(), 1);
    let (completion, _) = assemble(include_str!("../deepseek_pro_tool.sse"));
    let ids: Vec<_> = message(&completion)
        .tool_calls()
        .unwrap()
        .into_iter()
        .map(|call| call.id.0)
        .collect();
    assert_eq!(
        ids,
        [
            "call_00_KjKneXiYX4zsO45fAXFK0066",
            "call_01_eWvCJQmPmBOhEL04xwNE3985"
        ]
    );
}

/// Inception sends `"tool_calls": null` beside text and reports cached tokens.
#[test]
fn inception_nulls_and_cached_tokens() {
    let (completion, _) = assemble(include_str!("../inception_text.sse"));
    assert_eq!(
        serde_json::to_value(message(&completion)).unwrap(),
        serde_json::json!({"content": "Hello, how are you today?"})
    );
    assert_eq!(completion.usage.cache_read_input_tokens, 3);
    assert_eq!(completion.usage.input_tokens, 6);
    let (completion, _) = assemble(include_str!("../inception_tool.sse"));
    assert_eq!(message(&completion).tool_calls().unwrap().len(), 1);
    assert_eq!(
        completion.finish.as_ref().map(|f| &f.reason),
        Some(&FinishReason::ToolCalls)
    );
}

/// A stream cut before any finish is record-only.
#[test]
fn an_unfinished_stream_is_record_only() {
    let capture = include_str!("../mistral_text.sse");
    let cut: String = capture.lines().take(3).collect::<Vec<_>>().join("\n");
    let (completion, _) = assemble(&cut);
    assert!(failure(&completion).is_some());
}

#[test]
fn a_mid_stream_error_is_an_error() {
    let mut assembler = CompletionsAssembler::new();
    let error = assembler
        .apply(
            None,
            r#"{"error":{"message":"overloaded","type":"server_error","code":503}}"#,
        )
        .unwrap_err();
    assert!(error.to_string().contains("overloaded"));
}

/// subq streams `"reasoning": null` while the model reasons, then the whole
/// encrypted trace in the same delta as the first content token (captured
/// 2026-12-11). The trace is stored for replay and never reaches the live view as
/// thinking; the content beside it does.
#[test]
fn subq_encrypted_trace_is_stored_and_not_streamed_as_thinking() {
    let (completion, live) = assemble(include_str!("../subq_encrypted_tool.sse"));
    let stored = message(&completion);
    assert!(
        stored.as_map()["reasoning"]
            .as_str()
            .unwrap()
            .starts_with("rt1.0.")
    );
    assert!(stored.reasoning_text().is_empty());
    assert_eq!(stored.encrypted_reasoning().len(), 1);
    assert_eq!(stored.tool_calls().unwrap().len(), 1);
    assert!(!live.iter().any(|s| matches!(s, Streamed::Thinking { .. })));
    assert!(matches!(
        live.first(),
        Some(Streamed::Text { text, .. }) if text == "The"
    ));
}

/// Readable reasoning is held only until a character a trace cannot contain
/// arrives; what was held is released with it, and the rest streams as it comes.
#[test]
fn readable_reasoning_is_released_at_its_first_non_trace_character() {
    let mut assembler = CompletionsAssembler::new();
    let thinking: Vec<String> = ["Ha", "iku", ":", " 5", "-7"]
        .into_iter()
        .filter_map(|fragment| {
            let chunk = serde_json::json!({"choices": [{"delta": {"reasoning": fragment}}]});
            assembler.apply(None, &chunk.to_string()).unwrap()
        })
        .map(|streamed| match streamed {
            Streamed::Thinking { text, .. } => text,
            other => panic!("not thinking: {other:?}"),
        })
        .collect();
    assert_eq!(thinking, ["Haiku:", " 5", "-7"]);
}

/// Gemini's own endpoint leaves thinking out of `completion_tokens`: the recording has 52
/// there, and a total 130 above its prompt.
#[test]
fn gemini_thinking_is_counted_as_output() {
    let (completion, _) = assemble(include_str!("../gemini_parallel_tool.sse"));
    assert_eq!(completion.usage.input_tokens, 212);
    assert_eq!(completion.usage.output_tokens, 130);
}

/// Every other recording's total is its prompt and completion together, so its output is
/// the `completion_tokens` it reported.
#[test]
fn a_total_that_adds_up_leaves_completion_tokens_as_the_output() {
    let recordings = [
        (
            "deepseek_flash_text",
            include_str!("../deepseek_flash_text.sse"),
        ),
        (
            "deepseek_flash_tool",
            include_str!("../deepseek_flash_tool.sse"),
        ),
        (
            "deepseek_pro_tool",
            include_str!("../deepseek_pro_tool.sse"),
        ),
        ("inception_text", include_str!("../inception_text.sse")),
        ("inception_tool", include_str!("../inception_tool.sse")),
        (
            "mistral_reasoning",
            include_str!("../mistral_reasoning.sse"),
        ),
        (
            "mistral_reasoning_tool",
            include_str!("../mistral_reasoning_tool.sse"),
        ),
        ("mistral_text", include_str!("../mistral_text.sse")),
        ("mistral_tool", include_str!("../mistral_tool.sse")),
        ("ollama_tool", include_str!("../ollama_tool.sse")),
        (
            "openrouter_claude",
            include_str!("../openrouter_claude.sse"),
        ),
        (
            "openrouter_gemini",
            include_str!("../openrouter_gemini.sse"),
        ),
        (
            "subq_encrypted_tool",
            include_str!("../subq_encrypted_tool.sse"),
        ),
    ];
    for (name, capture) in recordings {
        let reported = capture
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data: ")?).ok())
            .filter_map(|chunk| chunk["usage"]["completion_tokens"].as_u64())
            .max()
            .unwrap_or_else(|| panic!("{name} reports usage"));
        let (completion, _) = assemble(capture);
        assert_eq!(completion.usage.output_tokens, reported, "{name}");
    }
}

/// A Gemini turn that spent its whole output limit thinking returns no content and a
/// `completion_tokens` of 0. The thinking counted, it is a turn cut off at the limit and
/// not an empty stream.
#[test]
fn a_gemini_turn_spent_thinking_ends_at_the_output_limit() {
    let chunk = serde_json::json!({
        "choices": [{"delta": {"role": "assistant"}, "finish_reason": "length", "index": 0}],
        "model": "gemini-3.7-flash",
        "usage": {"completion_tokens": 0, "prompt_tokens": 54514, "total_tokens": 58610},
    });
    let (completion, _) = assemble(&format!("data: {chunk}\n\ndata: [DONE]\n"));
    assert_eq!(failure(&completion).map(|failure| &failure.why), None);
    assert_eq!(
        completion.finish.as_ref().map(|finish| &finish.reason),
        Some(&FinishReason::OutputCap)
    );
    assert_eq!(completion.usage.output_tokens, 4096);
}
