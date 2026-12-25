//! `dev wire` renders a recorded session in the dialect its log records
//! (docs/log-and-projection.md).

use super::*;
use efference::record::log::{
    AssistantOutput, CompletionsMessage, LoggedInference, Payload, Provider, WireDialect,
};
use efference::record::persist::Log;
use serde_json::{Value, json};

/// Without `--dialect`, a session recorded on a `custom-completions` connection has a Chat
/// Completions body, the one `--dialect completions` renders, in both views.
#[tokio::test]
async fn a_completions_session_renders_in_completions_without_the_flag() {
    let dir = tempfile::TempDir::with_prefix("efference-dev-wire-").unwrap();
    let path = dir.path().join("log.jsonl");
    let mut log = Log::create(&path, None).unwrap();
    let answer = json!({"content": "hello", "reasoning_content": "greet back"});
    let Value::Object(answer) = answer else {
        unreachable!()
    };
    for payload in [
        Payload::preamble(
            "You are a test.",
            "",
            Default::default(),
            Some(LoggedInference::new(
                "local",
                Provider::Custom(WireDialect::Completions),
                "some-model",
            )),
        ),
        Payload::user("hi"),
        Payload::assistant(AssistantOutput::Completions(CompletionsMessage::from_map(
            answer,
        ))),
        Payload::user("again"),
    ] {
        log.append(0, payload).unwrap();
    }
    log.close().unwrap();

    let render = async |messages_only, dialect| -> Value {
        let rendered = wire(path.clone(), messages_only, WireFormat::Json, dialect, None)
            .await
            .unwrap();
        serde_json::from_str(&rendered).unwrap()
    };
    let conversation = [
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": "hello", "reasoning_content": "greet back"}),
        json!({"role": "user", "content": "again"}),
    ];

    let messages = render(true, None).await;
    assert_eq!(messages, json!(conversation));
    assert_eq!(messages, render(true, Some(ViewDialect::Completions)).await);

    let request = render(false, None).await;
    assert_eq!(request["stream_options"], json!({"include_usage": true}));
    assert_eq!(request.get("system"), None);
    assert_eq!(
        request["messages"][0],
        json!({"role": "system", "content": "You are a test."})
    );
    assert_eq!(request["messages"].as_array().unwrap()[1..], conversation);
    assert_eq!(request, render(false, Some(ViewDialect::Completions)).await);
}
