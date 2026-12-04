//! The `anthropic-version` each Messages endpoint is sent, and the sampling
//! temperature the direct Anthropic connection leaves out (docs/transport.md).

use super::*;
use crate::inference::testing::upstream::{Canned, Request, ScriptedUpstream};
use crate::record::log::RequestOrigin;
use crate::record::project::WireTurn;

/// The three providers that speak the Messages dialect, with the version each is sent.
const MESSAGES_PROVIDERS: [(Provider, &str); 3] = [
    (Provider::Anthropic, "2026-10-21"),
    (Provider::OpenRouter, "2023-06-01"),
    (Provider::Custom(WireDialect::Messages), "2023-06-01"),
];

/// A Messages stream that assembles: its first event, then the end of the stream.
const STREAM: &str = "event: message_start\ndata: {\"message\":{\"id\":\"msg-1\",\
    \"model\":\"m\",\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
    event: message_stop\ndata: {}\n\n";

/// The keepalive's non-streamed answer: usage alone.
const PING: &str = "{\"id\":\"msg-1\",\"model\":\"m\",\"usage\":{\"input_tokens\":1,\
    \"output_tokens\":0}}";

/// The request a turn (`ping` false) or a keepalive ping (`ping` true) sends for a
/// client on `provider` with the session temperature `temperature`.
async fn request(provider: Provider, temperature: Option<u8>, ping: bool) -> Request {
    let upstream = ScriptedUpstream::answering([if ping {
        Canned::json(200, PING)
    } else {
        Canned::stream(STREAM)
    }]);
    let client = Client::new(upstream.endpoint(provider, "/v1/messages"), "m", "sys")
        .with_temperature(temperature);
    if ping {
        client
            .keepalive(
                RequestOrigin::Keepalive,
                &SentRequest::new(Vec::new(), Vec::new(), ToolChoice::auto()),
            )
            .await
            .expect("the canned body parses");
    } else {
        client
            .complete(&[WireTurn::text("hello")], &[], ToolChoice::auto(), |_| {})
            .await
            .expect("the canned stream assembles");
    }
    upstream.requests().remove(0)
}

/// Every provider's version, read off the one table: the direct connection is sent
/// `2026-10-21`, the other Messages endpoints keep `2023-06-01`, and a provider that
/// speaks another dialect, or none, is sent no version.
#[test]
fn each_provider_has_its_own_api_version() {
    for (provider, version) in MESSAGES_PROVIDERS {
        assert_eq!(provider.anthropic_version(), Some(version), "{provider:?}");
    }
    for provider in [
        Provider::OpenAI,
        Provider::OpenAICodex,
        Provider::TypeSafe,
        Provider::Custom(WireDialect::Responses),
        Provider::Custom(WireDialect::Completions),
        Provider::Custom(WireDialect::SystemOne),
    ] {
        assert_eq!(provider.anthropic_version(), None, "{provider:?}");
    }
}

/// A turn and a keepalive ping carry the provider's version, so a ping never differs
/// from the turn whose cache it refreshes in the version it was sent.
#[tokio::test]
async fn turns_and_pings_carry_the_providers_api_version() {
    for (provider, version) in MESSAGES_PROVIDERS {
        for ping in [false, true] {
            let request = request(provider, None, ping).await;
            assert_eq!(
                request.header("anthropic-version"),
                Some(version),
                "{provider:?}, ping {ping}"
            );
        }
    }
}

/// A Models API read is sent the version the provider's turns are sent, except
/// OpenRouter's, which is sent none (`Endpoint::probe`).
#[tokio::test]
async fn a_probe_carries_the_providers_api_version() {
    for (provider, expected) in [
        (Provider::Anthropic, Some("2026-10-21")),
        (Provider::Custom(WireDialect::Messages), Some("2023-06-01")),
        (Provider::OpenRouter, None),
    ] {
        let upstream = ScriptedUpstream::answering([Canned::json(200, r#"{"data":[]}"#)]);
        let endpoint = upstream.endpoint(provider, "/v1/messages");
        endpoint
            .probe(&ScriptedUpstream::url("/v1/models"))
            .await
            .expect("the canned listing answers");
        let request = &upstream.requests()[0];
        assert_eq!(
            request.header("anthropic-version"),
            expected,
            "{provider:?}"
        );
    }
}

/// The direct connection's API refuses sampling parameters on every model, so a
/// session's temperature is left out of its turns and its pings alike, which keeps the
/// ping's envelope the turn's. OpenRouter and a custom Messages endpoint are sent the
/// temperature as before, each in its own range.
#[tokio::test]
async fn only_the_direct_connection_leaves_the_temperature_out() {
    for ping in [false, true] {
        let direct = request(Provider::Anthropic, Some(70), ping).await.json();
        assert_eq!(direct.get("temperature"), None, "ping {ping}: {direct}");

        for (provider, sent) in [
            (Provider::OpenRouter, 1.4),
            (Provider::Custom(WireDialect::Messages), 0.7),
        ] {
            let body = request(provider, Some(70), ping).await.json();
            assert_eq!(
                body.get("temperature"),
                Some(&serde_json::json!(sent)),
                "{provider:?}, ping {ping}: {body}"
            );
        }
    }
}
/// The direct connection leaves out the same value a pre-retirement header
/// records: the resume fixture writes 42, and the wire test uses 42, so the
/// header-to-client link and the client-to-wire omission are proved against one
/// setting (docs/transport.md, docs/resumption.md).
#[tokio::test]
async fn the_direct_connection_leaves_the_resumed_headers_temperature_out() {
    let body = request(Provider::Anthropic, Some(42), false).await.json();
    assert_eq!(body.get("temperature"), None, "{body}");
}

/// **The direct Anthropic envelope**, as the client posts it for a session that set a
/// temperature: every field the client sends, and no `temperature` between
/// `tool_choice` and `messages` (docs/transport.md).
/// `request_envelope_matches_expected_wire_bytes` pins the field's place where it is
/// sent; this pins its absence on the one provider that refuses it. A session's
/// provider is fixed for its life, so these bytes never change under a live cache, but
/// if this test fails, the change moves the prefix of every direct session, so update
/// it deliberately.
#[tokio::test]
async fn direct_anthropic_envelope_matches_expected_wire_bytes() {
    let tools = [serde_json::json!({
        "name": "bash",
        "description": "run a command",
        "input_schema": {"type": "object"},
    })];
    let upstream = ScriptedUpstream::answering([Canned::stream(STREAM)]);
    let client = Client::new(
        upstream.endpoint(Provider::Anthropic, "/v1/messages"),
        "claude-opus-5-5",
        "you are a harness",
    )
    .with_temperature(Some(70));
    client
        .complete(
            &[WireTurn::text("hello")],
            &tools,
            ToolChoice::auto(),
            |_| {},
        )
        .await
        .expect("the canned stream assembles");
    let expected = concat!(
        r#"{"model":"claude-opus-5-5","max_tokens":4096,"system":"you are a harness","#,
        r#""tools":[{"description":"run a command","input_schema":{"type":"object"},"name":"bash"}],"#,
        r#""tool_choice":{"type":"auto"},"#,
        r#""messages":[{"role":"user","content":[{"type":"text","text":"hello"}]}],"#,
        r#""stream":true}"#,
    );
    assert_eq!(upstream.requests()[0].body, expected);
}
