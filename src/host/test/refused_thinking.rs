//! A session whose earlier thinking Claude refuses (docs/transport.md), against a real
//! turn loop: the turn is answered, the refusal is recorded once, and a resume keeps the
//! recovered form unless the main model changed. The transport's half is tested in
//! `inference/api/test/refused_thinking.rs`.

use super::keepalive::{idle_for, main_loop, pinged_session, skipped};
use super::upstream_hold::start_with;
use super::*;
use crate::inference::api::{ThinkingOff, ThinkingSupport};
use crate::inference::testing::upstream::{Canned, Request, ScriptedUpstream, end_turn, events};
use crate::record::log::{LoggedInference, Provider};
use crate::session::submitted::SubmittedTurn;

/// The refusal as Anthropic documents it, for a request sent without the beta header.
const REFUSED: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\". That setting requires the `thinking-binding-controls-2026-08-01` value in the `anthropic-beta` header."}}"#;

const ADAPTIVE: ThinkingSupport = ThinkingSupport {
    adaptive: true,
    off: ThinkingOff::BetweenTools,
};

/// Whether `request` carries the setting that drops mismatched thinking, with the
/// beta header the setting needs. One without the other is a failure.
fn drops(request: &Request) -> bool {
    let setting = request.json()["thinking"]["block_binding"]["prefix_mismatch_behavior"].clone();
    let header = request.header("anthropic-beta");
    match (setting.as_str(), header) {
        (Some("drop_block"), Some("thinking-binding-controls-2026-08-01")) => true,
        (None, None) => false,
        other => panic!("the setting and its header go together: {other:?}"),
    }
}

/// The refusals the session recorded.
fn recorded(session: &Session) -> usize {
    session
        .snapshot()
        .iter()
        .filter(|entry| matches!(entry.payload, Payload::ThinkingRefused { .. }))
        .count()
}

/// How many turns the session has answered.
fn answers(session: &Session) -> usize {
    session
        .snapshot()
        .iter()
        .filter(|e| {
            matches!(&e.payload, Payload::Assistant { output, excluded: None }
                if output.text() == ["ok"])
        })
        .count()
}

/// The situation a user meets: a turn is refused for thinking the session already holds.
/// The turn is answered anyway, the transcript has one entry about it, and the next turn
/// is one request.
#[tokio::test(start_paused = true)]
async fn a_session_whose_thinking_is_refused_goes_on() {
    let upstream = ScriptedUpstream::new(|n| match n {
        0 => Canned::json(400, REFUSED),
        _ => Canned::stream(end_turn()),
    });
    let (_host, runtime, _dir) = start_with(&upstream, |boot| {
        boot.client = boot.client.clone().with_thinking(ADAPTIVE);
    })
    .await;
    let session = Arc::clone(runtime.session());
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until("the turn is answered or stalls", || {
            answers(&session) == 1 || session.stall().is_some()
        })
        .await;
    assert_eq!(session.stall().map(|stall| stall.detail), None);
    assert_eq!(recorded(&session), 1);

    session.submit_turn(SubmittedTurn::new("and again", "s2"));
    session
        .wait_until("the second turn is answered", || answers(&session) == 2)
        .await;
    assert_eq!(recorded(&session), 1, "recorded once");
    let sent: Vec<bool> = upstream.requests().iter().map(drops).collect();
    assert_eq!(sent, [false, true, true]);
}

/// The operator's interrupt during the resend ends the turn there. It is no evidence
/// against the setting, so the refusal is recorded and the next turn is one request.
#[tokio::test(start_paused = true)]
async fn an_interrupt_during_the_resend_keeps_the_setting() {
    let upstream = ScriptedUpstream::new(|n| {
        match n {
        0 => Canned::json(400, REFUSED),
        // The resend's stream opens and sends nothing more until the press ends it.
        1 => Canned::stream(events(&[
            r#"{"type":"message_start","message":{"model":"m","usage":{"input_tokens":1,"output_tokens":0}}}"#
                .to_string(),
        ]))
        .left_open(),
        _ => Canned::stream(end_turn()),
    }
    });
    let (_host, runtime, _dir) = start_with(&upstream, |boot| {
        boot.client = boot.client.clone().with_thinking(ADAPTIVE);
    })
    .await;
    let session = Arc::clone(runtime.session());
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until_with(&upstream, "the resend is out", || upstream.count() == 2)
        .await;
    session.interrupt(Default::default());
    session
        .wait_until("the turn ended", || session.loop_phase() == LoopPhase::Idle)
        .await;
    assert_eq!((answers(&session), recorded(&session)), (0, 1));
    assert_eq!(session.stall().map(|stall| stall.detail), None);

    session.submit_turn(SubmittedTurn::new("and again", "s2"));
    session
        .wait_until("the next turn is answered", || answers(&session) == 1)
        .await;
    let sent: Vec<bool> = upstream.requests().iter().map(drops).collect();
    assert_eq!(sent, [false, true, true]);
    assert_eq!(recorded(&session), 1);
}

/// A ping meets the refusal first, as one right after an adopted consolidation does: it
/// is sent again in the recovered form and the keepalive stays on.
#[tokio::test(start_paused = true)]
async fn a_ping_refused_for_its_thinking_keeps_the_keepalive_on() {
    let upstream = ScriptedUpstream::new(|n| match n {
        0 => Canned::json(400, REFUSED),
        _ => Canned::json(
            200,
            r#"{"id":"m","model":"m","usage":{"input_tokens":5000,"output_tokens":0}}"#,
        ),
    });
    let (shared, client) = pinged_session(&upstream, 5_000);
    let client = Arc::new(client.as_ref().clone().with_thinking(ADAPTIVE));
    idle_for(&shared, Duration::from_secs(60));
    let task = tokio::spawn(main_loop(
        client,
        Arc::clone(&shared),
        Vec::new(),
        Duration::ZERO,
        None,
    ));
    shared
        .wait_until_with(
            &upstream,
            "a later ping went out, or the loop ended",
            || upstream.count() >= 3 || task.is_finished(),
        )
        .await;
    assert!(!task.is_finished(), "{}", skipped(&shared));
    let sent: Vec<bool> = upstream.requests().iter().take(3).map(drops).collect();
    assert_eq!(sent, [false, true, true]);
    task.abort();
}

/// The log of a session refused while its main model was `claude-opus-5-6`, resumed since
/// on `model`.
fn refused_log(model: &str) -> Log {
    let on = |model: &str| {
        let main = LoggedInference::new("anthropic", Provider::Anthropic, model);
        Payload::preamble("You are m.", " …", Default::default(), Some(main))
    };
    let mut log = Log::in_memory();
    log.append(0, on("claude-opus-5-6")).unwrap();
    log.append(1, user("go")).unwrap();
    let refusal = Payload::ThinkingRefused {
        refusal: REFUSED.into(),
    };
    log.append(1, refusal).unwrap();
    log.append(1, on(model)).unwrap();
    log
}

/// A resumed session asks for the drop from its first request, on the model the refusal
/// was recorded on. On another main model it does not: the new one is asked afresh, and
/// its own refusal is recorded beside the first.
#[tokio::test(start_paused = true)]
async fn a_resume_restores_the_setting_on_the_same_model_only() {
    for (model, first, entries) in [
        ("claude-opus-5-6", true, 1),
        ("claude-sonnet-5-6", false, 2),
    ] {
        let upstream = ScriptedUpstream::new(move |n| match n {
            0 if !first => Canned::json(400, REFUSED),
            _ => Canned::stream(end_turn()),
        });
        let (_host, runtime, _dir) = start_with(&upstream, |boot| {
            boot.client = boot.client.clone().with_thinking(ADAPTIVE);
            boot.log = refused_log(model);
        })
        .await;
        let session = Arc::clone(runtime.session());
        session.submit_turn(SubmittedTurn::new("on", "s1"));
        session
            .wait_until("the turn is answered", || answers(&session) == 1)
            .await;
        assert_eq!(drops(&upstream.requests()[0]), first, "{model}");
        assert_eq!(recorded(&session), entries, "{model}");
    }
}
