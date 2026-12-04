//! The MCP mount's message against a host, at the boundary a mounting harness sits
//! on (docs/tools.md): an eligible send — a registered mount's nonblank message
//! naming no answer — arriving while its target asks lands as one durable note
//! attributed to the address the host derived from the mount's registration, and
//! every other send keeps the behavior it had: a turn without an ask, an explicit
//! answer, a stale reply refused without a note, a blank message still a continue,
//! an unproven sender still refused, a credential the host does not know refused
//! before any delivery with the ask pending and without, and a note the log cannot
//! record reported as a failure with nothing queued.

use super::*;
use crate::clients::client::Client;
use crate::clients::control_tools::{Message, RoomListVerb as List, RoomState};
use crate::protocol::turns::{Landing, mint_submission_id};
use crate::record::log::{AssistantOutput, Payload, ToolCall, WireState};
use crate::session::submitted::SubmittedTurn;
use mcplease::types::RequestContext;

/// The context in a call from Claude Code.
fn claude_code() -> RequestContext {
    RequestContext::from_params(Some(&serde_json::json!({
        "_meta": {
            mcplease::types::meta_keys::CLIENT_INFO:
                mcplease::types::Implementation::new("claude-code", "1.0"),
        }
    })))
}

/// A registered mount over `host`: its tools, and the private participant id its
/// registration minted. A room call drives the registration, as the MCP handshake
/// does (docs/rooms.md).
async fn registered(host: &Arc<Host>, roots: &Roots) -> (Control, String) {
    let (control, executor) = mount(host).await;
    let rooms = RoomState::mount_at(executor, roots.0.clone());
    List { follow: false }
        .execute(rooms.clone(), RequestContext::default())
        .await
        .expect("a room call answers");
    let participant = rooms.participant_id().await.expect("the mount registered");
    (control, participant)
}

/// The client at the host's root, bound to session `id` as the mount's executor
/// binds it.
async fn scoped_at(host: &Arc<Host>, id: &str) -> Client {
    Client::clone(&host_root(host).await).with_prefix(&format!("/sessions/{id}"))
}

/// An ask pending on `id`: the call logged so it has a handle, and the wait that
/// holds the ask open. The caller keeps the session and the wait alive.
fn asked(host: &Host, id: &str, call_id: &str, question: &str) -> (Arc<Session>, u64) {
    let session = host.session(id).expect(id);
    let call = ToolCall::new(
        crate::record::names::tools::ASK,
        call_id,
        serde_json::json!({ "question": question }),
    );
    let seq = session
        .append(
            1,
            Payload::assistant(AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![call],
            )),
        )
        .expect("the ask call is logged");
    (session, seq)
}

fn message(text: &str, reply_to: Option<&str>) -> Message {
    Message {
        agent: "child".into(),
        text: text.into(),
        words: Vec::new(),
        reply_to: reply_to.map(str::to_string),
    }
}

/// The mount's message while its target asks lands as one durable note attributed to
/// the address the host derived, the ask stays pending with no user turn, and an
/// explicit reply still answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mounts_message_during_an_ask_lands_as_one_attributed_note() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (control, participant) = registered(&host, &roots).await;
    let address = host
        .participant_address(&participant)
        .expect("the mount is live");
    let (session, seq) = asked(&host, "child", "toolu_q", "Which branch?");
    let mut wait = session.begin_ask("toolu_q", "Which branch?".into(), 1, 1);

    let said = message("not while it asks", None)
        .execute(control.clone(), claude_code())
        .await
        .expect("the message is left as a note");
    assert_eq!(
        said,
        format!(
            "left as a note in child's inbox; it is asking ({seq}) \"Which branch?\" — reply \
             with reply_to: \"{seq}\" to answer that. It reads the note at its next triage point"
        )
    );
    assert_eq!(
        session.asking().expect("still asking").call_id,
        "toolu_q",
        "the same ask, unchanged"
    );
    assert!(session.queued_turns().is_empty(), "no turn was queued");
    let arrivals: Vec<_> = session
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
            assert_eq!(
                notification.source, address,
                "attributed to the derived address"
            );
            assert_eq!(notification.body, "not while it asks");
        }
        _ => unreachable!("filtered above"),
    }

    let said = message("main", Some(&seq.to_string()))
        .execute(control, claude_code())
        .await
        .expect("the named reply answers");
    assert_eq!(
        said,
        format!("answered: child has your answer to {seq} \"Which branch?\" and goes on")
    );
    assert_eq!(wait.reply().await.expect("the reply").readable(), "main");
    host.swansong().shut_down().await;
}

/// The note carries the address the host derived from the credential, not the source
/// the submitting client claimed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_note_carries_the_address_the_host_derived() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (_, participant) = registered(&host, &roots).await;
    let address = host
        .participant_address(&participant)
        .expect("the mount is live");
    let (session, _seq) = asked(&host, "child", "toolu_q", "Which branch?");
    let _wait = session.begin_ask("toolu_q", "Which branch?".into(), 1, 1);

    // A source the sender picked, over the same wire the mount's own client uses.
    let turn = SubmittedTurn::new("with a claimed source", mint_submission_id())
        .sourced(Some("web".into()));
    let landing = Client::clone(&scoped_at(&host, "child").await)
        .submit(&turn, None, Some(&participant))
        .await
        .expect("the submission answers")
        .expect("the send is eligible");
    assert_eq!(landing, Landing::Noted);
    let arrivals: Vec<_> = session
        .snapshot()
        .into_iter()
        .filter(|entry| matches!(entry.payload, Payload::Ambient(_)))
        .collect();
    assert_eq!(arrivals.len(), 1, "one note: {arrivals:#?}");
    match &arrivals[0].payload {
        Payload::Ambient(notification) => {
            assert_eq!(notification.source, address);
            assert_ne!(notification.source, "web");
        }
        _ => unreachable!("filtered above"),
    }
    host.swansong().shut_down().await;
}

/// With nothing asked, the mount's message is still the next turn, not a note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_without_an_ask_is_still_the_next_turn() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (control, _participant) = registered(&host, &roots).await;
    let session = host.session("child").expect("child");

    let said = message("plain turn", None)
        .execute(control, claude_code())
        .await
        .expect("the turn is accepted");
    assert_eq!(said, "delivered: child is working on it");
    assert!(
        session
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
    host.swansong().shut_down().await;
}

/// A reply naming a question that was already answered is refused as stale — never
/// delivered as a note — even from a proven sender.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_reply_is_refused_without_a_note() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (_, participant) = registered(&host, &roots).await;
    let (session, answered) = asked(&host, "child", "toolu_q", "Delete the old migrations?");
    session
        .append_submission(
            1,
            Payload::tool_result("toolu_q", RawResult::text("no, keep them"), WireState::Raw),
            "sub-1".into(),
            None,
        )
        .expect("the old ask is answered in the log");
    let _wait = session.begin_ask("toolu_r", "And this?".into(), 1, 1);

    let turn = SubmittedTurn::new("yes, delete them", mint_submission_id());
    let refusal = Client::clone(&scoped_at(&host, "child").await)
        .submit(&turn, Some(&answered.to_string()), Some(&participant))
        .await
        .expect("the submission answers")
        .expect_err("the stale reply is refused");
    assert!(
        refusal.contains("was already answered by operator: \"no, keep them\""),
        "{refusal}"
    );
    assert!(
        session
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
    host.swansong().shut_down().await;
}

/// A blank message keeps the continue refusal while a question is pending: it is a
/// continue, not a note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_message_keeps_the_continue_refusal() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (control, _participant) = registered(&host, &roots).await;
    let (session, _seq) = asked(&host, "child", "toolu_q", "Which branch?");
    let _wait = session.begin_ask("toolu_q", "Which branch?".into(), 1, 1);

    let refused = message("", None)
        .execute(control, claude_code())
        .await
        .expect_err("a blank message continues nothing while asking")
        .to_string();
    assert_eq!(
        refused,
        "not continued: a question is pending — answer it with a turn to continue"
    );
    assert!(session.asking().is_some(), "still asking");
    assert!(
        session
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
    host.swansong().shut_down().await;
}

/// Without proof of a mount, the send is refused: a claimed client name with no
/// credential keeps the ordinary refusal, and a credential the host does not know is
/// refused before any delivery — the sender registers again, then sends again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sender_without_proof_keeps_the_refusal() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (session, seq) = asked(&host, "child", "toolu_q", "Which branch?");
    let _wait = session.begin_ask("toolu_q", "Which branch?".into(), 1, 1);

    // A claimed client name with no credential: an executor that registered nothing
    // and is not a mount sends none, so the ordinary refusal stands.
    let (control, _executor) = mount(&host).await;
    let refused = message("main", None)
        .execute(control, claude_code())
        .await
        .expect_err("no registration, no proof")
        .to_string();
    assert_eq!(
        refused,
        format!(
            "not delivered: child is asking ({seq}) \"Which branch?\" — reply with reply_to: \
             \"{seq}\""
        )
    );

    // A credential the host never minted is refused before any delivery, not read
    // as unproven: nothing queues, nothing is noted, and the ask stays pending.
    let turn = SubmittedTurn::new("main", mint_submission_id());
    let refusal = Client::clone(&scoped_at(&host, "child").await)
        .submit(&turn, None, Some("mcp_not_a_credential"))
        .await
        .expect("the submission answers")
        .expect_err("an unknown credential is refused before delivery");
    assert_eq!(
        refusal,
        "not delivered: this mount's room participant is unknown or has expired"
    );
    assert!(session.asking().is_some(), "still asking");
    assert!(session.queued_turns().is_empty(), "nothing was queued");
    assert!(
        session
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
    host.swansong().shut_down().await;
}

/// A carried credential the host does not know is refused before any delivery with
/// no ask pending either: nothing queues and nothing is noted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_credential_is_refused_without_an_ask_too() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let session = host.session("child").expect("child exists");

    let turn = SubmittedTurn::new("hello", mint_submission_id());
    let refusal = Client::clone(&scoped_at(&host, "child").await)
        .submit(&turn, None, Some("mcp_not_a_credential"))
        .await
        .expect("the submission answers")
        .expect_err("an unknown credential is refused before delivery");
    assert_eq!(
        refusal,
        "not delivered: this mount's room participant is unknown or has expired"
    );
    assert!(session.queued_turns().is_empty(), "nothing was queued");
    assert!(
        session
            .snapshot()
            .into_iter()
            .all(|entry| !matches!(entry.payload, Payload::Ambient(_))),
        "nothing was noted"
    );
    host.swansong().shut_down().await;
}

/// The wire marker a client recovers from: the registry's refusal of a mount
/// credential is `409 not_delivered` with `detail.reason: "unknown_participant"`, and a
/// pending ask stays in the same `detail` rather than being replaced. A refusal with no
/// registry to consult is not marked (`mcp_verbs.rs` covers that side).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_credential_marks_its_not_delivered_body() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (session, _seq) = asked(&host, "child", "toolu_q", "Proceed?");
    let _wait = session.begin_ask("toolu_q", "Proceed?".into(), 1, 1);
    let server = host_server(&host).await;

    let refused = server
        .post("/sessions/child/v1/turns")
        .with_json_body(&serde_json::json!({
            "text": "hello",
            "participant": "mcp_not_a_credential",
        }))
        .await;
    refused.assert_status(409);
    let body: Value = serde_json::from_str(refused.body()).unwrap();
    assert_eq!(body["code"], "not_delivered");
    assert_eq!(body["detail"]["reason"], "unknown_participant");
    assert_eq!(
        body["detail"]["call_id"], "toolu_q",
        "the pending ask is kept: {body}"
    );
    host.swansong().shut_down().await;
}

/// A note the log cannot record is reported as a failure — never a success, and
/// nothing is queued or held — and the ask stays pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_the_log_cannot_record_fails_the_send() {
    let roots = Roots::new();
    let host = hosting(&roots, &["child"]).await;
    let (control, _participant) = registered(&host, &roots).await;
    let (session, _seq) = asked(&host, "child", "toolu_q", "Which branch?");
    let _wait = session.begin_ask("toolu_q", "Which branch?".into(), 1, 1);
    *session.fail_log_append.lock().unwrap() = Some("the log is full".into());

    let refused = message("a note", None)
        .execute(control, claude_code())
        .await
        .expect_err("the note is not recorded")
        .to_string();
    // The refusal rides `internal`, so the client's error carries the rendered
    // response and the message arrives inside it rather than bare.
    assert!(
        refused.contains(
            "not delivered: the note was not recorded (the log is full); nothing is \
             queued and the question stays pending — send it again"
        ),
        "{refused}"
    );
    assert!(session.asking().is_some(), "still asking");
    assert!(session.queued_turns().is_empty());
    assert!(
        !session.has_pending_notifications(),
        "no entry, and nothing held in memory"
    );
    host.swansong().shut_down().await;
}
