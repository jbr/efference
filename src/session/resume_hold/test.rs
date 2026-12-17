//! Tests for `resume_hold.rs` (docs/resumption.md): which sessions start held, what
//! releases the hold and what does not, the phase a parked loop shows and returns to,
//! the continue's verdict while held, and the statuses a resume restored.

use super::*;
use crate::record::log::{AssistantOutput, InterruptOrigin, Telemetry, WireState};
use crate::session::continuation::Continues;
use crate::session::status::SessionStatus;

const HELD: LoopPhase = LoopPhase::Blocked {
    reason: BlockedReason::ResumeHeld,
};

/// A log that stopped mid-batch: an earlier call ran and was answered, so the log has
/// the `CallStarted` markers a current host writes, and the last completion's `bash`
/// call never started.
fn stopped_mid_batch() -> Log {
    let mut log = Log::in_memory();
    log.append(1, Payload::user("go")).unwrap();
    log.append(1, assistant_calling("c0")).unwrap();
    log.append(1, Payload::Telemetry(Telemetry::call_started("c0")))
        .unwrap();
    log.append(
        1,
        Payload::tool_result("c0", RawResult::text("zero"), WireState::Raw),
    )
    .unwrap();
    log.append(2, assistant_calling("c1")).unwrap();
    log
}

fn assistant_calling(id: &str) -> Payload {
    Payload::assistant(AssistantOutput::from_legacy_messages(
        vec![],
        vec![],
        vec![ToolCall::new(
            crate::record::names::tools::BASH,
            id,
            serde_json::json!({ "command": "true" }),
        )],
    ))
}

fn held_session() -> Arc<Session> {
    let (session, _turns) = Session::from_log(stopped_mid_batch());
    session
}

/// Park a waiter at the hold from `from`, returning its handle once the phase shows it.
async fn parked(session: &Arc<Session>, from: LoopPhase) -> tokio::task::JoinHandle<HoldWait> {
    session.set_phase(from);
    let waiter = Arc::clone(session);
    let handle = tokio::spawn(async move { waiter.await_resume_release().await });
    session
        .wait_until("the wait parks at the hold", || {
            session.loop_phase() == HELD
        })
        .await;
    handle
}

/// **Only a resume at a pending batch starts held.** A new session, and one whose log
/// ends cleanly, return from the check at once.
#[tokio::test]
async fn only_a_log_ending_at_a_pending_batch_starts_held() {
    assert!(held_session().resume_held());

    let (fresh, _turns) = Session::in_memory();
    assert!(!fresh.resume_held());
    assert_eq!(fresh.await_resume_release().await, HoldWait::Released);

    let mut clean = stopped_mid_batch();
    clean
        .append(
            2,
            Payload::tool_result("c1", RawResult::text("one"), WireState::Raw),
        )
        .unwrap();
    let (clean, _turns) = Session::from_log(clean);
    assert!(!clean.resume_held());
}

/// **A turn releases the hold**, and the parked loop goes back to the phase it parked
/// from — moved by the release itself, before the loop wakes.
#[tokio::test]
async fn a_turn_releases_the_hold_into_the_phase_it_parked_from() {
    let session = held_session();
    let waiter = parked(&session, LoopPhase::Executing).await;

    session.submit_client_turn(SubmittedTurn::new("go on", "s1"));
    assert_eq!(
        session.loop_phase(),
        LoopPhase::Executing,
        "the release moves the phase"
    );
    assert_eq!(waiter.await.unwrap(), HoldWait::Released);
    assert!(!session.resume_held());
    assert_eq!(
        session.await_resume_release().await,
        HoldWait::Released,
        "cleared for good"
    );
}

/// **A decision at the gate releases it, an abort included**: the abort ends the turn,
/// and what the batch captured before the stop is triaged then.
#[tokio::test]
async fn a_gate_decision_releases_the_hold_whether_it_approves_or_aborts() {
    for aborted in [true, false] {
        let session = held_session();
        session.person_acted(PersonAction::Decision { aborted });
        assert!(!session.resume_held(), "aborted: {aborted}");
    }
}

/// **An interrupt ends the wait** and leaves the latch set for the caller, and the hold
/// itself in place.
#[tokio::test]
async fn an_interrupt_ends_the_wait_with_the_latch_set() {
    let session = held_session();
    let waiter = parked(&session, LoopPhase::Requesting).await;

    session.interrupt(InterruptOrigin::default());
    assert_eq!(waiter.await.unwrap(), HoldWait::Interrupted);
    assert!(session.interrupt_pending(), "the latch is the caller's");
    assert_eq!(session.loop_phase(), LoopPhase::Requesting);
    assert!(session.resume_held());
}

/// **A continue releases the hold**, accepted whether the loop is parked at it or has not
/// reached it yet. Taken before the loop first runs, it sets no continue for the idle
/// loop, which would start a second trajectory once the batch's had ended.
#[tokio::test]
async fn a_continue_is_accepted_and_starts_nothing_more() {
    let session = held_session();
    assert_eq!(session.loop_phase(), LoopPhase::Idle);
    assert_eq!(session.continue_verdict(), Ok(Continues::Release));
    session.request_continue(Default::default()).unwrap();
    assert!(!session.resume_held());
    assert!(!session.continue_pending());

    let session = held_session();
    let waiter = parked(&session, LoopPhase::Executing).await;
    assert_eq!(session.continue_verdict(), Ok(Continues::Release));
    session.request_continue(Default::default()).unwrap();
    assert_eq!(waiter.await.unwrap(), HoldWait::Released);
    assert!(!session.continue_pending());
}

/// **What a resume restored is not news**: the hold, and a question opened again. A
/// question opened afresh is.
#[tokio::test]
async fn a_restored_status_is_told_apart_from_a_new_one() {
    let session = held_session();
    let _waiter = parked(&session, LoopPhase::Executing).await;
    assert!(session.restored_by_resume(&session.status()));
    session.release_resume_hold();

    let reopened = session.reopen_ask("ask_1", "Which branch?".into(), 1, 1);
    let status = session.status();
    assert!(matches!(status, SessionStatus::Asking { .. }));
    assert!(session.restored_by_resume(&status));
    drop(reopened);

    let fresh = session.begin_ask("ask_2", "Which branch?".into(), 1, 1);
    assert!(!session.restored_by_resume(&session.status()));
    drop(fresh);
}
