//! When a session's title is asked for, relative to its turns' requests
//! (docs/session-title.md, *When it runs*): each test runs a whole session against an
//! upstream that is sent its title asks like any other request.

use super::upstream_hold::start_with;
use super::*;
use crate::curation::triage::Triager;
use crate::host::runtime::SessionRuntime;
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, Turnstile, end_turn};
use crate::record::log::{LoggedInference, Provider, Summary};
use crate::session::submitted::SubmittedTurn;
use trillium_tokio::Swansong;

/// The start of a stream that stays open: a response that has begun and not ended.
const BEGUN: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":\
    {\"model\":\"m\",\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n";

/// Longer than any delay in the path of a title ask, on a paused clock.
const A_WHILE: Duration = Duration::from_secs(30);

/// A session whose agent is served by `upstream`, idle. Its triage is the agent's own
/// model, or `triage`'s when one is given.
async fn session_on(
    upstream: &ScriptedUpstream,
    triage: Option<&ScriptedUpstream>,
) -> (Swansong, SessionRuntime, tempfile::TempDir) {
    start_with(upstream, |boot| {
        if let Some(triage) = triage {
            let endpoint = triage.endpoint(Provider::Anthropic, "/v1/messages");
            boot.triager = Triager::own(Client::new(endpoint, "small", "sys"));
        }
    })
    .await
}

/// Whether each request `upstream` was sent is a title ask, in arrival order.
fn asks(upstream: &ScriptedUpstream) -> Vec<bool> {
    let requests = upstream.requests();
    requests
        .iter()
        .map(|request| request.body.contains("say what this session is for"))
        .collect()
}

/// The title ask reads the prefix the first turn's request writes, and an entry is
/// readable only once that response has begun: so no ask is sent while the response is
/// awaited, and one is sent when it begins, without waiting for it to end.
#[tokio::test(start_paused = true)]
async fn the_first_title_ask_waits_for_the_first_response_to_begin() {
    let first = Turnstile::new();
    let held = first.clone();
    let upstream = ScriptedUpstream::scripting_title_asks(move |n| match n {
        0 => Canned::stream(BEGUN).left_open().held(&held),
        _ => Canned::stream(end_turn()),
    });
    let (host, runtime, _dir) = session_on(&upstream, None).await;
    let session = runtime.session();
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until_with(&upstream, "the turn's request", || upstream.count() == 1)
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false], "sent before the response began");

    first.admit();
    session
        .wait_until_with(&upstream, "the title ask", || upstream.count() == 2)
        .await;
    assert_eq!(asks(&upstream), [false, true]);
    host.shut_down().await;
}

/// A compaction leaves a prefix no request has sent, so the ask at the next turn waits
/// for that turn's response as a new session's does.
#[tokio::test(start_paused = true)]
async fn a_title_ask_after_a_compaction_waits_for_the_next_response_to_begin() {
    let after = Turnstile::new();
    let held = after.clone();
    let upstream = ScriptedUpstream::scripting_title_asks(move |n| match n {
        2 => Canned::stream(BEGUN).left_open().held(&held),
        _ => Canned::stream(end_turn()),
    });
    let (host, runtime, _dir) = session_on(&upstream, None).await;
    let session = runtime.session();
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    let titled = || {
        let log = session.snapshot();
        log.iter().any(|e| matches!(e.payload, Payload::Title(_)))
    };
    session.wait_until("the first title", titled).await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false, true]);

    let writer = LoggedInference::new("c", Provider::Anthropic, "m");
    let upto = session.snapshot().last().unwrap().seq;
    session
        .append(
            1,
            Payload::Summary(Summary::compaction(upto, "so far", writer)),
        )
        .unwrap();
    session.submit_turn(SubmittedTurn::new("and now", "s2"));
    session
        .wait_until_with(&upstream, "the next turn's request", || {
            upstream.count() == 3
        })
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false, true, false]);

    after.admit();
    session
        .wait_until_with(&upstream, "the title ask", || upstream.count() == 4)
        .await;
    assert_eq!(asks(&upstream), [false, true, false, true]);
    host.shut_down().await;
}

/// A refused first request has written no prefix, so no title is asked for until a later
/// turn's response begins.
#[tokio::test(start_paused = true)]
async fn a_refused_first_request_sends_no_title_ask() {
    let upstream = ScriptedUpstream::scripting_title_asks(|n| match n {
        0 => Canned::json(400, r#"{"error":{"message":"no"}}"#),
        _ => Canned::stream(end_turn()),
    });
    let (host, runtime, _dir) = session_on(&upstream, None).await;
    let session = runtime.session();
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until_with(&upstream, "the refused request", || upstream.count() == 1)
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false]);

    session.submit_turn(SubmittedTurn::new("again", "s2"));
    session
        .wait_until_with(&upstream, "the title ask", || upstream.count() == 3)
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false, false, true]);
    host.shut_down().await;
}

/// A stream whose first event is an error has written no prefix either: the ask waits for
/// the retry's response, not for the error.
#[tokio::test(start_paused = true)]
async fn an_error_as_the_first_event_sends_no_title_ask() {
    let retry = Turnstile::new();
    let held = retry.clone();
    let upstream = ScriptedUpstream::scripting_title_asks(move |n| match n {
        0 => Canned::stream(
            "event: error\ndata: {\"type\":\"error\",\"error\":\
             {\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        ),
        1 => Canned::stream(BEGUN).left_open().held(&held),
        _ => Canned::stream(end_turn()),
    });
    let (host, runtime, _dir) = session_on(&upstream, None).await;
    let session = runtime.session();
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until_with(&upstream, "the retry", || upstream.count() == 2)
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false, false]);

    retry.admit();
    session
        .wait_until_with(&upstream, "the title ask", || upstream.count() == 3)
        .await;
    assert_eq!(asks(&upstream), [false, false, true]);
    host.shut_down().await;
}

/// A separate triage model reads no prefix of the agent's, so its ask goes out while the
/// first response is still awaited.
#[tokio::test(start_paused = true)]
async fn a_title_ask_on_a_separate_triage_model_does_not_wait() {
    let upstream = ScriptedUpstream::scripting_title_asks(|_| Canned::silent());
    let triage = ScriptedUpstream::scripting_title_asks(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = session_on(&upstream, Some(&triage)).await;
    let session = runtime.session();
    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until_with(&triage, "the title ask", || triage.count() == 1)
        .await;
    assert_eq!(asks(&triage), [true]);
    host.shut_down().await;
}

/// An ask waiting for a response that never begins ends with the session, and does not
/// keep it in memory.
#[tokio::test(start_paused = true)]
async fn a_waiting_title_ask_ends_with_the_session() {
    let upstream = ScriptedUpstream::scripting_title_asks(|_| Canned::silent());
    let (host, runtime, _dir) = session_on(&upstream, None).await;
    let session = Arc::downgrade(runtime.session());
    runtime
        .session()
        .submit_turn(SubmittedTurn::new("go", "s1"));
    runtime
        .session()
        .wait_until_with(&upstream, "the turn's request", || upstream.count() == 1)
        .await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asks(&upstream), [false]);

    host.shut_down().await;
    runtime.finished().await.unwrap();
    tokio::time::sleep(A_WHILE).await;
    assert!(
        session.upgrade().is_none(),
        "something still holds the session"
    );
}
