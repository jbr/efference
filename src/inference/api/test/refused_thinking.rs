//! Tests for the recovery from a refusal of earlier thinking (docs/transport.md): a 400
//! saying that a block is bound to a different conversation is answered with one resend
//! asking for such blocks to be dropped, and the client asks for that from then on.

use super::forced_choice::STREAM;
use super::images::{carries_image, with_image};
use super::*;
use crate::inference::testing::upstream::{Canned, Request, ScriptedUpstream, Turnstile};
use crate::record::project::WireTurn;
use serde_json::json;

/// The refusal as Anthropic documents it, without the sentence naming what changed.
const REFUSAL: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\"."}}"#;

/// The neighbouring error the docs warn about: a signature that does not verify, which
/// the setting would not clear.
const BAD_SIGNATURE: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block"}}"#;

fn client_of(upstream: &ScriptedUpstream, provider: Provider) -> Client {
    Client::new(
        upstream.endpoint(provider, "/v1/messages"),
        "claude-opus-5-6",
        "sys",
    )
    .with_thinking(ThinkingSupport {
        adaptive: true,
        off: ThinkingOff::BetweenTools,
    })
}

fn answering(replies: &[(u16, &'static str)]) -> ScriptedUpstream {
    ScriptedUpstream::answering(replies.iter().map(|&(status, body)| {
        if status == 200 {
            Canned::stream(body)
        } else {
            Canned::json(status, body)
        }
    }))
}

async fn ask(client: &Client, turns: &[WireTurn]) -> Result<Completion, Error> {
    client
        .complete(turns, &[], ToolChoice::auto(), |_| {})
        .await
}

fn beta(request: &Request) -> Option<&str> {
    request.header("anthropic-beta")
}

/// The resend differs from the refused request by the setting and its header alone, and
/// that is the form later requests take, a clone's included.
#[tokio::test]
async fn a_refusal_is_answered_by_dropping_the_blocks_and_remembered() {
    let upstream = answering(&[(400, REFUSAL), (200, STREAM), (200, STREAM)]);
    let client = client_of(&upstream, Provider::Anthropic);
    let clone = client.clone();
    let turns = [WireTurn::text("go on")];
    ask(&client, &turns).await.unwrap();
    assert!(client.thinking_refused().is_some());
    ask(&clone, &turns).await.unwrap();

    let requests = upstream.requests();
    let mut expected = requests[0].json();
    assert_eq!(
        expected["thinking"],
        json!({"type": "adaptive", "display": "summarized"})
    );
    assert_eq!(beta(&requests[0]), None);
    expected["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior": "drop_block"});
    for request in &requests[1..] {
        assert_eq!(request.json(), expected);
        assert_eq!(beta(request), Some("thinking-binding-controls-2026-08-01"));
    }
}

/// A resend refused in the same words ends there: two requests, the error returned, and
/// nothing learned. The turns carry an image, whose own recovery would otherwise send the
/// refused thinking again.
#[tokio::test]
async fn a_second_refusal_is_returned_without_another_resend() {
    let upstream = answering(&[(400, REFUSAL), (400, REFUSAL)]);
    let client = client_of(&upstream, Provider::Anthropic);
    let error = ask(&client, &with_image()).await.unwrap_err();
    assert!(error.to_string().contains("bound to a different"));
    assert_eq!(upstream.count(), 2);
    assert_eq!(client.thinking_refused(), None);
    assert_eq!(client.images_refused(), None);
}

/// Once the setting is on, a refusal in the same words is not resent at all.
#[tokio::test]
async fn a_refusal_despite_the_setting_is_terminal() {
    let upstream = answering(&[(400, REFUSAL)]);
    let client = client_of(&upstream, Provider::Anthropic);
    client.drop_refused_thinking("recorded before a restart");
    assert!(ask(&client, &[WireTurn::text("go on")]).await.is_err());
    assert_eq!(upstream.count(), 1);
    assert!(beta(&upstream.requests()[0]).is_some());
}

/// Any other 400 is one request, the neighbouring signature error included.
#[tokio::test]
async fn another_400_is_not_resent() {
    let upstream = answering(&[(400, BAD_SIGNATURE)]);
    let client = client_of(&upstream, Provider::Anthropic);
    assert!(ask(&client, &[WireTurn::text("go on")]).await.is_err());
    assert_eq!(upstream.count(), 1);
    assert_eq!(client.thinking_refused(), None);
}

/// A gateway may not pass the header through, so nothing is resent on one, and a client
/// told to drop thinking sends neither field there.
#[tokio::test]
async fn only_the_direct_connection_recovers() {
    let custom = Provider::Custom(WireDialect::Messages);
    for provider in [Provider::OpenRouter, custom] {
        let upstream = answering(&[(400, REFUSAL), (200, STREAM)]);
        let client = client_of(&upstream, provider);
        let turns = [WireTurn::text("go on")];
        assert!(ask(&client, &turns).await.is_err());
        assert_eq!(client.thinking_refused(), None);
        client.drop_refused_thinking("elsewhere");
        ask(&client, &turns).await.unwrap();
        assert_eq!(upstream.count(), 2);
        assert_eq!(beta(&upstream.requests()[1]), None);
        assert!(!upstream.requests()[1].body.contains("block_binding"));
    }
}

/// The setting beside thinking off is a 400, so a request that turns thinking off
/// carries neither field.
#[tokio::test]
async fn a_request_with_thinking_off_carries_no_setting() {
    let upstream = answering(&[(200, STREAM)]);
    let client = client_of(&upstream, Provider::Anthropic);
    client.drop_refused_thinking("earlier");
    client
        .complete(
            &[WireTurn::text("safe?")],
            &[],
            ToolChoice::force("spot"),
            |_| {},
        )
        .await
        .unwrap();
    let request = &upstream.requests()[0];
    assert_eq!(request.json()["thinking"], json!({"type": "between_tools"}));
    assert_eq!(beta(request), None);
}

/// Two requests in flight on clones, both sent before either was refused: each is resent
/// once, and the client keeps one refusal.
#[tokio::test]
async fn concurrent_refusals_are_each_resent_once() {
    let gate = Turnstile::new();
    let held = gate.clone();
    let upstream = ScriptedUpstream::new(move |n| match n {
        0 | 1 => Canned::json(400, REFUSAL).held(&held),
        _ => Canned::stream(STREAM),
    });
    let client = client_of(&upstream, Provider::Anthropic);
    let clone = client.clone();
    let turns = [WireTurn::text("go on")];
    let both_sent = async {
        while upstream.count() < 2 {
            let arrived = upstream.arrived();
            if upstream.count() < 2 {
                arrived.await;
            }
        }
        gate.open();
    };
    let (one, two, ()) = tokio::join!(ask(&client, &turns), ask(&clone, &turns), both_sent);
    one.unwrap();
    two.unwrap();
    let sent: Vec<bool> = upstream
        .requests()
        .iter()
        .map(|r| beta(r).is_some())
        .collect();
    assert_eq!(sent, [false, false, true, true]);
    assert!(client.thinking_refused().is_some());
}

/// The wording is the diagnosis: a resend that meets an outage keeps the setting, so the
/// loop's next attempt is not refused first, and the outage's own error is what the retry
/// schedule reads.
#[tokio::test(start_paused = true)]
async fn an_outage_on_the_resend_keeps_the_setting() {
    let upstream = answering(&[(400, REFUSAL), (408, r#"{"error":"timed out"}"#)]);
    let client = client_of(&upstream, Provider::Anthropic);
    let error = ask(&client, &[WireTurn::text("go on")]).await.unwrap_err();
    assert_eq!(error_status(&error), Some(408));
    assert!(client.thinking_refused().is_some());
}

/// Both recoveries in one request: the resend is accepted for its thinking and refused
/// for its images, so the image recovery follows and the request succeeds.
#[tokio::test]
async fn a_refusal_of_images_on_the_resend_is_recovered_from_too() {
    const NO_IMAGES: &str =
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"no image input"}}"#;
    let upstream = answering(&[
        (400, REFUSAL),
        (400, NO_IMAGES),
        (400, REFUSAL),
        (200, STREAM),
    ]);
    let client = client_of(&upstream, Provider::Anthropic);
    ask(&client, &with_image()).await.unwrap();
    assert!(client.thinking_refused().is_some());
    assert!(client.images_refused().is_some());
    let last = &upstream.requests()[3];
    assert!(beta(last).is_some());
    assert!(!carries_image(&last.json()));
}
