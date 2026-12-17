//! The resume hold (docs/resumption.md): what a resumed session's pending batch would
//! send or run waits for a person — a triage of what it captured, a call a rule clears,
//! the model request after a redirect — and an interrupt at the hold ends the turn.
//! A continue or a turn taken before the loop first runs lets the batch go on once.

use super::*;
use crate::config::testing::ConfigFixture;
use crate::config::{CommandStance, LoadedConfig};

fn two_verdicts_then_done(n: usize) -> Canned {
    match n {
        0 => Canned::stream(verdict(&["all", "all"])),
        _ => Canned::stream(end_turn()),
    }
}

fn verdict_then_done(n: usize) -> Canned {
    match n {
        0 => Canned::stream(verdict(&["all"])),
        _ => Canned::stream(end_turn()),
    }
}

async fn parked(session: &Session) {
    session
        .wait_until("the loop waits at the resume hold", || {
            session.loop_phase() == HELD
        })
        .await;
}

/// Two calls that each captured their result before the stop.
fn two_captured() -> Log {
    stopped_log(
        vec![call("c1", "printf one"), call("c2", "printf two")],
        &["c1", "c2"],
        |log| {
            captured(log, "c1", "captured-one");
            captured(log, "c2", "captured-two");
        },
    )
}

/// A call that never started, which the session's `[commands]` rule clears.
fn never_started() -> Log {
    stopped_log(vec![call("c1", "printf ran-output")], &["c1"], |_| {})
}

fn printf_clears(boot: &mut SessionBoot<StaticSpotter>) {
    boot.role = LoadedConfig {
        role: ConfigFixture::new()
            .with_command("printf", CommandStance::Clear)
            .build(),
        ..LoadedConfig::default()
    };
}

/// **What the batch captured waits for a person before its triage**, then one triage
/// decides it all, and the calls do not run again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn captured_results_wait_for_a_continue_before_their_triage() {
    let upstream = ScriptedUpstream::new(two_verdicts_then_done);
    let (host, runtime, _dir) = launch(&upstream, two_captured(), |_| {});
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    assert_eq!(upstream.count(), 0, "no triage before a person acts");
    assert_eq!(verdicts(&session.snapshot()), 0);

    session.request_continue(Default::default()).unwrap();
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    assert_eq!(upstream.count(), 2, "one triage, then the model's turn");
    let triage = upstream.requests()[0].body.clone();
    assert!(
        triage.contains("captured-one") && triage.contains("captured-two"),
        "{triage}"
    );
    let log = session.snapshot();
    assert_eq!(verdicts(&log), 2);
    assert_eq!(started_calls(&log, "c1"), 1, "nothing ran again");
    assert_eq!(started_calls(&log, "c2"), 1);
}

/// **The status at the hold names where the batch stopped**, from the session's latest
/// `Resumed` entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_status_at_the_hold_names_the_stop_point() {
    let upstream = ScriptedUpstream::new(verdict_then_done);
    let stopped_at = crate::record::log::StoppedAt::Call {
        call_id: CallId("c1".into()),
        call: "bash `printf ran-output`".into(),
    };
    let log = stopped_log_at(
        vec![call("c1", "printf ran-output")],
        &["c1"],
        Some(stopped_at.clone()),
        |_| {},
    );
    let (host, runtime, _dir) = launch(&upstream, log, printf_clears);
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    let view = session.status_view("held", &session.status());
    assert_eq!(
        view.condition,
        crate::protocol::status::Condition::Blocked {
            block: crate::protocol::status::Block::ResumeHeld {
                stopped_at: Some(stopped_at)
            }
        }
    );
    session.request_continue(Default::default()).unwrap();
    finished(&session, &upstream, 2).await;
    host.shut_down().await;
}

/// **A call a rule clears does not run until a person acts.** Its turn, sent while the
/// loop waits, lets the call run and is delivered after the batch's results.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_a_rule_clears_waits_for_a_person() {
    let upstream = ScriptedUpstream::new(verdict_then_done);
    let (host, runtime, _dir) = launch(&upstream, never_started(), printf_clears);
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    let log = session.snapshot();
    assert_eq!(started_calls(&log, "c1"), 0, "the call has not run");
    assert!(results_of(&log, "c1").is_empty());
    assert_eq!(
        spots_of(&log, "c1"),
        0,
        "the rule cleared it without the spotter"
    );
    assert_eq!(upstream.count(), 0);

    session.submit_client_turn(SubmittedTurn::new("carry on", "s1"));
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    let log = session.snapshot();
    assert_eq!(started_calls(&log, "c1"), 1);
    assert_eq!(results_of(&log, "c1").len(), 1);
    let said = last_seq(&log, |e| says(e, "carry on")).expect("the turn is in the log");
    let last_verdict =
        last_seq(&log, |e| matches!(e.payload, Payload::ResultVerdict { .. })).unwrap();
    assert!(said > last_verdict, "the turn follows the batch's results");
    let requests = upstream.requests();
    assert!(
        requests[0].body.contains("ran-output"),
        "the triage reads the result"
    );
    assert!(!requests[0].body.contains("carry on"));
    assert!(requests[1].body.contains("carry on"));
}

/// **A call the spotter cleared before the stop waits too.** Its recorded read approves
/// it with no second spotter request, and it runs once a person continues.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recorded_clear_approves_and_waits_for_a_person() {
    let log = stopped_log(vec![call("c1", "printf ran-output")], &["c1"], |log| {
        log.append(2, Payload::Spot(Spot::new("c1", Stance::Clear, "in scope")))
            .unwrap();
    });
    let upstream = ScriptedUpstream::new(verdict_then_done);
    let (host, runtime, _dir) = launch(&upstream, log, |_| {});
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    assert_eq!(started_calls(&session.snapshot(), "c1"), 0);
    assert_eq!(upstream.count(), 0);

    session.request_continue(Default::default()).unwrap();
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    let log = session.snapshot();
    assert_eq!(started_calls(&log, "c1"), 1);
    assert_eq!(spots_of(&log, "c1"), 1, "the spotter was not asked again");
    assert!(upstream.requests()[0].body.contains("ran-output"));
}

/// **An interrupt at the hold ends the turn** before the call runs: the call is paired
/// with the stand-in an interrupt before a call leaves, nothing is sent, and the loop
/// goes idle with no hold left over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_at_the_hold_ends_the_turn_before_the_call_runs() {
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, never_started(), printf_clears);
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    session.interrupt(Default::default());
    session
        .wait_until("the turn ends", || session.loop_phase() == LoopPhase::Idle)
        .await;
    host.shut_down().await;

    let log = session.snapshot();
    assert_eq!(started_calls(&log, "c1"), 0, "the call never ran");
    let result = results_of(&log, "c1");
    let [result] = result.as_slice() else {
        panic!("one result: {result:?}");
    };
    assert!(matches!(
        &result.payload,
        Payload::ToolResult { raw, wire: WireState::Raw, .. }
            if raw.is_error && raw.content == "aborted by user"
    ));
    assert_eq!(upstream.count(), 0);
    assert!(!session.resume_held());
}

/// **An interrupt at the triage's hold withholds what was captured** without a request,
/// as an interrupted triage does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_at_the_triage_hold_withholds_the_results() {
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, two_captured(), |_| {});
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    session.interrupt(Default::default());
    session
        .wait_until("the turn ends", || session.loop_phase() == LoopPhase::Idle)
        .await;
    host.shut_down().await;

    let log = session.snapshot();
    let interrupted = log
        .iter()
        .filter(|e| {
            matches!(
                e.payload,
                Payload::ResultVerdict {
                    wire: WireState::Interrupted(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(interrupted, 2);
    assert_eq!(upstream.count(), 0);
}

/// **A redirect no person wrote does not send the next request.** An autonomous
/// session's recorded gate becomes the permission review's redirect inside the loop; the
/// model request it leads to waits at the hold until a continue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_autonomous_redirect_waits_at_the_hold_before_its_request() {
    let log = stopped_log(vec![call("c1", "printf one")], &["c1"], |log| {
        gated(log, "c1");
    });
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, log, |boot| boot.autonomous = true);
    let session = Arc::clone(runtime.session());

    parked(&session).await;
    let log = session.snapshot();
    assert_eq!(results_of(&log, "c1").len(), 1, "the call is answered");
    assert_eq!(started_calls(&log, "c1"), 0);
    assert!(
        matches!(log.last().map(|e| &e.payload), Some(Payload::User(_))),
        "the redirect is the last entry"
    );
    assert_eq!(upstream.count(), 0, "the request waits");

    session.request_continue(Default::default()).unwrap();
    finished(&session, &upstream, 1).await;
    host.shut_down().await;
    assert_eq!(upstream.count(), 1);
}

/// **Continues taken before the loop first runs start one trajectory.** The first
/// releases the hold; the second, with the hold clear, is the continue the loop takes as
/// it enters the batch. Neither is left for the idle loop to start a second one with.
#[tokio::test(start_paused = true)]
async fn continues_before_the_loop_runs_start_one_trajectory() {
    let upstream = ScriptedUpstream::new(two_verdicts_then_done);
    let (host, runtime, _dir) = launch(&upstream, two_captured(), |_| {});
    let session = Arc::clone(runtime.session());

    // The runtime is single-threaded: the loop has not run yet.
    session.request_continue(Default::default()).unwrap();
    assert!(!session.resume_held());
    session.request_continue(Default::default()).unwrap();

    finished(&session, &upstream, 2).await;
    // Virtual time: the sleep ends once every task has nothing left to do.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        upstream.count(),
        2,
        "one triage and one turn, nothing after"
    );
    assert!(!session.continue_pending());
    assert_eq!(session.loop_phase(), LoopPhase::Idle);
    host.shut_down().await;
}

/// **A turn sent before the loop first runs follows the batch.** It lets the batch go on
/// and is delivered after the batch's results, not ahead of them.
#[tokio::test(start_paused = true)]
async fn a_turn_before_the_loop_runs_follows_the_batch() {
    let upstream = ScriptedUpstream::new(two_verdicts_then_done);
    let (host, runtime, _dir) = launch(&upstream, two_captured(), |_| {});
    let session = Arc::clone(runtime.session());

    // The runtime is single-threaded: the loop has not run yet.
    session.submit_client_turn(SubmittedTurn::new("carry on", "s1"));
    finished(&session, &upstream, 2).await;
    host.shut_down().await;

    let log = session.snapshot();
    let said = last_seq(&log, |e| says(e, "carry on")).expect("the turn is in the log");
    let last_verdict =
        last_seq(&log, |e| matches!(e.payload, Payload::ResultVerdict { .. })).unwrap();
    assert!(said > last_verdict, "the turn follows the batch's results");
    let requests = upstream.requests();
    assert!(!requests[0].body.contains("carry on"));
    assert!(requests[1].body.contains("carry on"));
}
