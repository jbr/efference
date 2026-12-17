//! A gate open when the host stopped (docs/resumption.md): open again as soon as the
//! session resumes, on the spotter's recorded read, unannounced; once decided, the batch
//! lands at one triage, and a turn sent meanwhile follows the batch's results.

use super::*;
use crate::record::log::Approval;
use crate::record::project::{ApiBlock, Role};

/// The log both gate tests start from: one call captured its result before the stop, and
/// the next was held at the gate.
fn captured_then_gated() -> Log {
    stopped_log(
        vec![call("c1", "printf one"), call("c2", "printf two-output")],
        &["c1", "c2"],
        |log| {
            captured(log, "c1", "captured-one");
            gated(log, "c2");
        },
    )
}

fn two_verdicts_then_done(n: usize) -> Canned {
    match n {
        0 => Canned::stream(verdict(&["all", "all"])),
        _ => Canned::stream(end_turn()),
    }
}

async fn gate_open(session: &Session) {
    session
        .wait_until("the gate is open", || session.pending_gate().is_some())
        .await;
}

fn approve(session: &Session, id: &str) {
    assert!(session.resolve_approval(&CallId(id.into()), Approval::Approve, Default::default()));
}

/// **A held gate is open again at once, as recorded.** The loop reaches it with no
/// request of any kind: the spotter is not asked again and no second `Spot` is written,
/// the gate shows the recorded reason, and no moment announces it. Once approved, the
/// call runs, the captured call does not, and one triage decides both results.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_gate_opens_again_from_its_recorded_spot() {
    let upstream = ScriptedUpstream::new(two_verdicts_then_done);
    let (host, runtime, _dir) = launch(&upstream, captured_then_gated(), |_| {});
    let session = Arc::clone(runtime.session());

    gate_open(&session).await;
    assert_eq!(session.loop_phase(), LoopPhase::Gated);
    assert_eq!(upstream.count(), 0);
    let log = session.snapshot();
    assert_eq!(spots_of(&log, "c2"), 1, "the spotter was not asked again");
    assert!(
        moments(&log, MomentKind::Gate).is_empty(),
        "no second announcement"
    );
    let state: Value = serde_json::from_str(&session.state_json()).unwrap();
    assert_eq!(state["gate"]["call_id"], "c2");
    assert_eq!(state["gate"]["reason"], "out of scope");

    approve(&session, "c2");
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    let log = session.snapshot();
    assert_eq!(results_of(&log, "c1").len(), 1);
    assert_eq!(
        started_calls(&log, "c1"),
        1,
        "the captured call did not run again"
    );
    assert_eq!(results_of(&log, "c2").len(), 1);
    assert_eq!(started_calls(&log, "c2"), 1);
    assert_eq!(spots_of(&log, "c2"), 1);
    assert_eq!(
        verdicts(&log),
        2,
        "both results were decided at the one triage"
    );
    let triage = upstream.requests()[0].body.clone();
    assert!(
        triage.contains("captured-one") && triage.contains("two-output"),
        "the first request is the triage over both results: {triage}"
    );

    // The wire carries both results after the completion and no reopen notice.
    let messages = session.project_messages();
    let answered = messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .unwrap();
    match &answered.content[..] {
        [ApiBlock::ToolResult { .. }, ApiBlock::ToolResult { .. }] => {}
        other => panic!("expected [result, result], got {other:?}"),
    }
    let wire = serde_json::to_string(&messages).unwrap();
    assert!(
        !wire.contains("session resumed"),
        "the resume's notice stays off the wire: {wire}"
    );
}

/// **A turn sent while the gate is open follows the batch.** It is not appended before
/// the calls' results, since a `User` entry after unanswered `tool_use` blocks breaks the
/// wire; it is delivered after them, and the triage is not shown it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_sent_while_the_gate_is_open_follows_the_batch() {
    let upstream = ScriptedUpstream::new(two_verdicts_then_done);
    let (host, runtime, _dir) = launch(&upstream, captured_then_gated(), |_| {});
    let session = Arc::clone(runtime.session());

    gate_open(&session).await;
    session.submit_client_turn(SubmittedTurn::new("carry on", "s1"));
    approve(&session, "c2");
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    let log = session.snapshot();
    let said = last_seq(&log, |e| says(e, "carry on")).expect("the turn is in the log");
    let last_verdict =
        last_seq(&log, |e| matches!(e.payload, Payload::ResultVerdict { .. })).unwrap();
    let last_result = last_seq(&log, |e| matches!(e.payload, Payload::ToolResult { .. })).unwrap();
    assert!(
        said > last_verdict && said > last_result,
        "the turn follows the batch: {said} vs {last_result}, {last_verdict}"
    );
    let requests = upstream.requests();
    assert!(
        !requests[0].body.contains("carry on"),
        "the triage is not shown it"
    );
    assert!(
        requests[1].body.contains("carry on"),
        "the next request carries it"
    );
}

/// **An event does not start a triage while the gate is open.** The loop is inside the
/// batch, not idle: the notification waits in the inbox, and nothing is sent or run.
#[tokio::test(start_paused = true)]
async fn an_event_leaves_the_open_gate_alone() {
    let log = stopped_log(vec![call("c1", "printf one")], &["c1"], |log| {
        gated(log, "c1");
    });
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, log, |_| {});
    let session = Arc::clone(runtime.session());
    gate_open(&session).await;

    session.notify(Notification::new("watcher", "something happened", None));
    // Virtual time: the sleep ends once every task has nothing left to do.
    tokio::time::sleep(Duration::from_millis(800)).await;

    assert_eq!(upstream.count(), 0, "no request of any kind");
    assert!(session.pending_gate().is_some(), "the gate is still open");
    assert!(results_of(&session.snapshot(), "c1").is_empty());
    assert!(session.has_pending_notifications(), "the event waits");
    host.shut_down().await;
}
