//! The thinking of turns a summary keeps (docs/log-and-projection.md), as a running
//! session sends it: a consolidation adopted while a response is in flight.

use super::upstream_hold::start_with;
use super::*;
use crate::inference::testing::upstream::{Canned, Request, ScriptedUpstream, Turnstile};
use crate::record::log::{LoggedInference, Provider, Summary};
use crate::session::submitted::SubmittedTurn;
use serde_json::json;

/// An answer that thought, signed as `signature`, and then said `ok`.
fn thinking_answer(signature: &str) -> String {
    let events = [
        json!({"type": "message_start", "message": {"id": "m", "model": "m",
            "usage": {"input_tokens": 1, "output_tokens": 0}}}),
        json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "hm"}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": signature}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1,
            "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "text_delta", "text": "ok"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 9}}),
        json!({"type": "message_stop"}),
    ];
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

/// The signatures `request` replays, in order.
fn signatures(request: &Request) -> Vec<String> {
    request.json()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter_map(|block| block["signature"].as_str().map(str::to_string))
        .collect()
}

fn answers(session: &Session) -> usize {
    session
        .snapshot()
        .iter()
        .filter(|e| matches!(&e.payload, Payload::Assistant { excluded: None, .. }))
        .count()
}

/// A session on Claude whose log opens with one user entry, the one [`adopt`] replaces.
async fn on_claude(upstream: &ScriptedUpstream) -> (Swansong, SessionRuntime, tempfile::TempDir) {
    start_with(upstream, |boot| {
        let main = LoggedInference::new("anthropic", Provider::Anthropic, "claude-opus-5-6");
        let preamble = Payload::preamble("You are m.", " …", Default::default(), Some(main));
        boot.log = Log::in_memory();
        boot.log.append(0, preamble).unwrap();
        boot.log.append(0, user("the opening")).unwrap();
    })
    .await
}

/// What a detached consolidation appends when it is adopted: an account of the opening.
fn adopt(session: &Session) {
    let log = session.snapshot();
    let opening = log
        .iter()
        .find(|e| matches!(e.payload, Payload::User(_)))
        .unwrap()
        .seq;
    let summary = Summary::consolidation(opening, opening, "account");
    session.append(1, Payload::Summary(summary)).unwrap();
}

/// Submit turn `n` and wait for its answer, the `n`th.
async fn ask(session: &Session, n: usize) {
    session.submit_turn(SubmittedTurn::new("go", format!("s{n}")));
    session
        .wait_until("the turn is answered", || answers(session) == n)
        .await;
}

/// The first two answers were minted before the summary, the second of them in flight as
/// it was adopted. The request after it replays neither block, and the one after that
/// replays the block minted since.
#[tokio::test(start_paused = true)]
async fn a_request_after_a_summary_replays_only_thinking_minted_since() {
    let gate = Turnstile::new();
    let held = gate.clone();
    let upstream = ScriptedUpstream::new(move |n| {
        let answer = Canned::stream(thinking_answer(&format!("sig-{n}")));
        if n == 1 { answer.held(&held) } else { answer }
    });
    let (_host, runtime, _dir) = on_claude(&upstream).await;
    let session = Arc::clone(runtime.session());

    ask(&session, 1).await;
    session.submit_turn(SubmittedTurn::new("go", "s2"));
    session
        .wait_until_with(&upstream, "the second request", || upstream.count() == 2)
        .await;
    adopt(&session);
    gate.admit();
    session
        .wait_until("the held answer", || answers(&session) == 2)
        .await;
    ask(&session, 3).await;
    ask(&session, 4).await;

    let sent: Vec<_> = upstream.requests().iter().map(signatures).collect();
    assert_eq!(sent[1], ["sig-0"], "before the summary");
    assert_eq!(sent[2], Vec::<String>::new(), "after it");
    assert_eq!(sent[3], ["sig-2"], "minted since");
}

/// A summary adopted while the loop waits to try a failed request again. The retry sends
/// the turns the first attempt did, so its answer was minted before the summary though
/// the retry went out after it.
#[tokio::test(start_paused = true)]
async fn a_retry_across_a_summary_was_minted_before_it() {
    let upstream = ScriptedUpstream::new(|n| match n {
        1 => Canned::json(408, r#"{"error":"timed out"}"#),
        _ => Canned::stream(thinking_answer(&format!("sig-{n}"))),
    });
    let (_host, runtime, _dir) = on_claude(&upstream).await;
    let session = Arc::clone(runtime.session());

    ask(&session, 1).await;
    session.submit_turn(SubmittedTurn::new("go", "s2"));
    session
        .wait_until("the retry is waited for", || {
            session.upstream_retry_for_test().get().is_some()
        })
        .await;
    adopt(&session);
    assert_eq!(upstream.count(), 2, "adopted before the retry went out");
    session
        .wait_until("the retry is answered", || answers(&session) == 2)
        .await;
    ask(&session, 3).await;
    ask(&session, 4).await;

    let requests = upstream.requests();
    assert_eq!(requests[1].body, requests[2].body, "the same turns again");
    let sent: Vec<_> = requests.iter().map(signatures).collect();
    assert_eq!(sent[3], Vec::<String>::new());
    assert_eq!(sent[4], ["sig-3"], "minted since");
}

/// A summary adopted after the turns were projected and before the request was sent, as
/// one can be while the loop waits for a login.
#[tokio::test(start_paused = true)]
async fn a_summary_before_the_request_is_sent_leaves_its_answer_outdated() {
    let upstream = ScriptedUpstream::new(|n| Canned::stream(thinking_answer(&format!("sig-{n}"))));
    let (_host, runtime, _dir) = on_claude(&upstream).await;
    let session = Arc::clone(runtime.session());
    *session.before_request.lock().unwrap() = Some(Box::new(adopt));
    ask(&session, 1).await;
    ask(&session, 2).await;
    ask(&session, 3).await;
    let sent: Vec<_> = upstream.requests().iter().map(signatures).collect();
    assert!(!upstream.requests()[0].body.contains("account"));
    assert_eq!(sent[1], Vec::<String>::new());
    assert_eq!(sent[2], ["sig-1"]);
}
