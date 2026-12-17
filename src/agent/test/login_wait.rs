//! The spotter on a connection that needs login (docs/transport.md): the permission
//! cascade waits for the login in the phase `blocked` rather than failing closed to the
//! human gate, asks the rung once the login is stored, and an interrupt ends the wait
//! without running the call. Both rungs are covered: the prose rung through a login,
//! the decisions rung through an interrupt.

use super::cascade::RecordingFrontend;
use super::*;
use crate::curation::spotter::ForkSpot;
use crate::curation::spotter::jev::JevSpot;
use crate::inference::chatgpt::test_support::{access_token, needing_login, store_grant};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, tool_call};
use crate::platform::secrets::Secrets;
use crate::record::log::Provider;

/// The phase the cascade holds while it waits.
const WAITING: LoopPhase = LoopPhase::Blocked {
    reason: BlockedReason::NeedsLogin,
};

/// A move the default policy gates, so the spotter is asked about it.
fn gated() -> ToolCall {
    bash_call("rm -rf ./build")
}

/// A ChatGPT login with nothing stored in `secrets`, renewed as a host renews its logins.
fn login_needed(secrets: &Arc<Secrets>) -> crate::inference::api::AuthValue {
    let auth = needing_login(secrets, "codex");
    tokio::spawn(auth.clone().keep_renewed());
    auth
}

/// The prose rung's verdict waits for the login instead of failing closed: nothing is
/// sent and the human gate is not reached while it waits; once a grant is stored the
/// rung is asked once, and its `clear` approves the move.
#[tokio::test(start_paused = true)]
async fn the_spotter_waits_for_a_login_and_asks_once_one_is_stored() {
    let secrets = Arc::new(Secrets::in_memory());
    let auth = login_needed(&secrets);
    let upstream = ScriptedUpstream::answering([Canned::stream(tool_call(
        "c1",
        "spot",
        r#"{"stance":"clear","reason":"fine"}"#,
    ))]);
    let spotter = ForkSpot::new(
        upstream
            .endpoint(Provider::Anthropic, "/v1/messages")
            .with_auth_value(auth),
        "m",
    );
    let (shared, _rx) = Session::in_memory();
    shared.set_phase(LoopPhase::Executing);
    let mut frontend = RecordingFrontend::answering(Approval::Abort);
    let call = gated();
    let toolbox = Toolbox::bash_only();
    let live = Restored::default();

    let judging = judge(
        &mut frontend,
        &shared,
        &spotter,
        &toolbox,
        1,
        &call,
        None,
        &live,
    );
    let logging_in = async {
        shared
            .wait_until("the spotter waits for a login", || {
                shared.loop_phase() == WAITING
            })
            .await;
        assert_eq!(upstream.count(), 0, "{}", upstream.describe());
        store_grant(&secrets, "codex", &access_token("acct-1", "plus"));
    };
    let (approval, ()) = tokio::join!(judging, logging_in);

    assert_eq!(approval.unwrap(), Approval::Approve);
    assert_eq!(upstream.count(), 1, "{}", upstream.describe());
    assert!(
        frontend.decisions.is_empty(),
        "the human gate was not asked"
    );
    assert_eq!(shared.loop_phase(), LoopPhase::Executing);
    let spots: Vec<Spot> = shared
        .snapshot()
        .into_iter()
        .filter_map(|e| match e.payload {
            Payload::Spot(spot) => Some(spot),
            _ => None,
        })
        .collect();
    assert_eq!(spots.len(), 1, "one verdict, the model's: {spots:?}");
    assert_eq!(spots[0].origin, Origin::Model);
}

/// An interrupt ends the decisions rung's wait: the call is aborted rather than gated,
/// no verdict is recorded, and the latch stays set for the junctures that end the turn.
#[tokio::test(start_paused = true)]
async fn an_interrupt_ends_the_spotters_wait() {
    let secrets = Arc::new(Secrets::in_memory());
    let auth = login_needed(&secrets);
    let upstream = ScriptedUpstream::answering([]);
    let spotter = JevSpot::new(
        upstream
            .endpoint(Provider::OpenRouter, "/api/v1/messages")
            .with_auth_value(auth),
        "jev",
    );
    let (shared, _rx) = Session::in_memory();
    shared.set_phase(LoopPhase::Executing);
    let mut frontend = RecordingFrontend::answering(Approval::Approve);
    let call = gated();
    let toolbox = Toolbox::bash_only();
    let live = Restored::default();

    let judging = judge(
        &mut frontend,
        &shared,
        &spotter,
        &toolbox,
        1,
        &call,
        None,
        &live,
    );
    let interrupting = async {
        shared
            .wait_until("the spotter waits for a login", || {
                shared.loop_phase() == WAITING
            })
            .await;
        shared.interrupt(Default::default());
    };
    let (approval, ()) = tokio::join!(judging, interrupting);

    assert_eq!(approval.unwrap(), Approval::Abort);
    assert_eq!(upstream.count(), 0, "{}", upstream.describe());
    assert!(
        frontend.decisions.is_empty(),
        "the human gate was not asked"
    );
    assert!(
        shared.interrupt_pending(),
        "the latch is left for the turn's end"
    );
    assert!(
        !shared
            .snapshot()
            .iter()
            .any(|e| matches!(e.payload, Payload::Spot(_))),
        "no verdict is recorded"
    );
}
