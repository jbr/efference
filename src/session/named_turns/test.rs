//! A turn that names the question it answers (docs/control-api.md).

use super::*;
use crate::protocol::turns::mint_submission_id;
use crate::record::log::{AssistantOutput, ContentBlock, RawResult, WireState};

fn session() -> Arc<Session> {
    Session::in_memory().0
}

fn turn(text: &str) -> SubmittedTurn {
    SubmittedTurn::new(text, mint_submission_id()).sourced(Some("session[parent]".into()))
}

/// Log an assistant turn issuing an `ask` with `call_id`; returns its seq, the handle.
fn asks(shared: &Session, call_id: &str, question: &str) -> Seq {
    let call = ToolCall::new(
        crate::record::names::tools::ASK,
        call_id,
        serde_json::json!({ "question": question }),
    );
    shared
        .append(
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![],
                vec![ContentBlock::Text("one question".into())],
                vec![call],
            )),
        )
        .unwrap()
}

/// While a question is pending, a turn naming none is refused with the question and
/// its handle, and the question is still pending after.
#[tokio::test]
async fn a_turn_naming_no_question_is_refused_while_one_is_pending() {
    let shared = session();
    shared.append(1, Payload::User(vec![])).unwrap();
    let seq = asks(&shared, "toolu_q", "Delete the old migrations?");
    let _wait = shared.begin_ask("toolu_q", "Delete the old migrations?".into(), 1, 1);
    let refusal = shared
        .submit_named_turn(turn("yes"), None, None)
        .unwrap_err();
    assert_eq!(
        refusal.message("child", None),
        format!(
            "not delivered: child is asking ({seq}) \"Delete the old migrations?\" — reply with \
             reply_to: \"{seq}\""
        )
    );
    assert!(shared.asking().is_some(), "still asking");
    assert!(shared.queued_turns().is_empty(), "and nothing was queued");
}

/// A turn naming the pending question answers it.
#[tokio::test]
async fn a_turn_naming_the_pending_question_answers_it() {
    let shared = session();
    let seq = asks(&shared, "toolu_q", "Proceed?");
    let mut wait = shared.begin_ask("toolu_q", "Proceed?".into(), 1, 1);
    let landing = shared
        .submit_named_turn(turn("go ahead"), Some(&seq.to_string()), None)
        .unwrap();
    assert_eq!(landing, Landing::Answered);
    let reply = wait.reply().await.expect("the reply");
    assert_eq!(reply.readable(), "go ahead");
    assert_eq!(reply.source.as_deref(), Some("session[parent]"));

    // The call id names it as well as the handle does.
    let second = asks(&shared, "toolu_r", "And this?");
    drop(wait);
    let mut wait = shared.begin_ask("toolu_r", "And this?".into(), 1, 1);
    assert_eq!(
        shared.submit_named_turn(turn("yes"), Some("toolu_r"), None),
        Ok(Landing::Answered),
        "{second}"
    );
    assert!(wait.reply().await.is_some());
}

/// A reply naming a question that was already answered is refused with who answered it
/// and what they said — never delivered as a new message.
#[tokio::test]
async fn a_stale_reply_is_refused_naming_who_answered() {
    let shared = session();
    let seq = asks(&shared, "toolu_q", "Delete the old migrations?");
    shared
        .append_submission(
            1,
            Payload::tool_result("toolu_q", RawResult::text("no, keep them"), WireState::Raw),
            "sub-1".into(),
            None,
        )
        .unwrap();
    let refusal = shared
        .submit_named_turn(turn("yes, delete them"), Some(&seq.to_string()), None)
        .unwrap_err();
    assert_eq!(
        refusal.message("child", Some("session[parent]")),
        format!(
            "not delivered: child's question {seq} \"Delete the old migrations?\" was already \
             answered by operator: \"no, keep them\"; to send this as a new message instead, \
             leave out reply_to"
        )
    );
    assert!(shared.queued_turns().is_empty(), "nothing was queued");
}

/// A reply naming something that is not a question is refused, and so is a blank one.
#[tokio::test]
async fn a_reply_to_a_non_question_or_a_blank_reply_is_refused() {
    let shared = session();
    let seq = shared
        .append(
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![ToolCall::new(
                    crate::record::names::tools::BASH,
                    "toolu_b",
                    serde_json::json!({ "command": "ls" }),
                )],
            )),
        )
        .unwrap();
    let refusal = shared
        .submit_named_turn(turn("ok"), Some(&seq.to_string()), None)
        .unwrap_err();
    assert_eq!(
        refusal.message("child", None),
        format!(
            "not delivered: {seq} is a bash call, not a question; reply_to takes the seq of a \
             question child asked, as shown in its status"
        )
    );
    assert_eq!(
        shared.submit_named_turn(turn("  "), Some(&seq.to_string()), None),
        Err(NotDelivered::Blank)
    );
}

/// With no question pending, a turn naming none lands as a turn: at once on an idle
/// loop.
#[tokio::test]
async fn a_turn_naming_none_lands_when_nothing_is_asked() {
    let shared = session();
    assert_eq!(
        shared.submit_named_turn(turn("hello"), None, None),
        Ok(Landing::Now)
    );
    assert_eq!(shared.queued_turns().len(), 1);
    assert_eq!(
        shared.submit_named_turn(turn("and this"), None, None),
        Ok(Landing::Queued),
        "behind the first"
    );
}

/// A proven mount's message that names no answer, arriving while a question is
/// pending, lands as one durable attributed note: the question stays pending and is
/// still answerable, no user turn opens, and nothing is queued.
#[tokio::test]
async fn a_mount_send_during_an_ask_lands_as_one_attributed_note() {
    let shared = session();
    shared.append(1, Payload::User(vec![])).unwrap();
    let seq = asks(&shared, "toolu_q", "Delete the old migrations?");
    let mut wait = shared.begin_ask("toolu_q", "Delete the old migrations?".into(), 1, 1);
    let sender = MountSender {
        address: "claude-code/busy-harbor".into(),
    };
    assert_eq!(
        shared.submit_named_turn(turn("not while it asks"), None, Some(&sender)),
        Ok(Landing::Noted)
    );
    assert_eq!(
        shared.asking().expect("still asking").call_id,
        "toolu_q",
        "the same ask, unchanged"
    );
    assert!(shared.queued_turns().is_empty(), "no turn was queued");
    let arrivals: Vec<_> = shared
        .snapshot()
        .into_iter()
        .filter(|entry| matches!(entry.payload, Payload::Ambient(_)))
        .collect();
    assert_eq!(
        arrivals.len(),
        1,
        "exactly one ambient entry: {arrivals:#?}"
    );
    match &arrivals[0].payload {
        Payload::Ambient(notification) => {
            assert_eq!(notification.source, "claude-code/busy-harbor");
            assert_eq!(notification.body, "not while it asks");
            assert_eq!(notification.slot, None);
        }
        _ => unreachable!("filtered above"),
    }
    assert!(
        shared.has_pending_notifications(),
        "the note waits for a triage"
    );
    assert_eq!(
        shared.submit_named_turn(turn("yes, delete them"), Some(&seq.to_string()), None),
        Ok(Landing::Answered),
        "the question is still answerable by name"
    );
    assert_eq!(
        wait.reply().await.expect("the reply").readable(),
        "yes, delete them"
    );
}

/// Only an eligible send notes: a blank message and a reply naming a question are
/// held to their existing refusals even from a proven mount.
#[tokio::test]
async fn only_an_eligible_send_notes() {
    let shared = session();
    let seq = asks(&shared, "toolu_q", "Delete the old migrations?");
    shared
        .append_submission(
            1,
            Payload::tool_result("toolu_q", RawResult::text("no, keep them"), WireState::Raw),
            "sub-1".into(),
            None,
        )
        .unwrap();
    let _wait = shared.begin_ask("toolu_r", "And this?".into(), 1, 1);
    let sender = MountSender {
        address: "claude-code/busy-harbor".into(),
    };
    // A stale reply is refused as stale, never delivered as a note.
    let refusal = shared
        .submit_named_turn(
            turn("yes, delete them"),
            Some(&seq.to_string()),
            Some(&sender),
        )
        .unwrap_err();
    assert!(
        refusal
            .message("child", None)
            .contains("was already answered"),
        "{refusal:?}"
    );
    // A blank message naming no answer keeps the asking refusal.
    let refusal = shared
        .submit_named_turn(turn("  "), None, Some(&sender))
        .unwrap_err();
    assert!(
        refusal
            .message("child", None)
            .starts_with("not delivered: child is asking"),
        "{refusal:?}"
    );
    assert!(
        shared
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
}

/// A note the log cannot record is an error, and nothing is held back: no entry, no
/// in-memory queue, and the question stays pending for a retry.
#[tokio::test]
async fn a_note_the_log_cannot_record_fails_the_send() {
    let shared = session();
    let _seq = asks(&shared, "toolu_q", "Proceed?");
    let _wait = shared.begin_ask("toolu_q", "Proceed?".into(), 1, 1);
    *shared.fail_log_append.lock().unwrap() = Some("the log is full".into());
    let sender = MountSender {
        address: "claude-code/busy-harbor".into(),
    };
    let refusal = shared
        .submit_named_turn(turn("a note"), None, Some(&sender))
        .unwrap_err();
    assert_eq!(
        refusal.message("child", None),
        "not delivered: the note was not recorded (the log is full); nothing is queued and \
         the question stays pending — send it again"
    );
    assert!(shared.asking().is_some(), "still asking");
    assert!(shared.queued_turns().is_empty());
    assert!(
        !shared.has_pending_notifications(),
        "no entry, and nothing held in memory"
    );
    // The retry lands once the log accepts again.
    assert_eq!(
        shared.submit_named_turn(turn("a note"), None, Some(&sender)),
        Ok(Landing::Noted)
    );
}
