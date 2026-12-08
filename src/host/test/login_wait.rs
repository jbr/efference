//! A request whose connection needs login waits for the login and goes on by itself
//! (docs/transport.md): the turn's request and a result triage wait in the phase
//! `blocked` with reason `needs_login`, send nothing meanwhile, and are sent once when a
//! login is stored; a continue reads the state again and stays blocked; an interrupt
//! ends the wait.
//!
//! The connection is a ChatGPT login with nothing stored, its renewal task running as a
//! host runs it (`AuthValue::keep_renewed`), so storing a grant is the login: the task
//! reads the store once a minute, and a test waits that minute out on the paused clock.

use super::runtime::{boot, started, workdir};
use super::upstream_hold::start_with;
use super::*;
use crate::curation::triage::Triager;
use crate::inference::api::AuthValue;
use crate::inference::chatgpt::test_support::{access_token, needing_login, store_grant};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, end_turn, tool_call};
use crate::platform::secrets::Secrets;
use crate::protocol::status::{Block, Condition};
use crate::record::log::{Payload, Provider, WireState};
use crate::session::submitted::SubmittedTurn;
use trillium_tokio::Swansong;

/// The phase a request waiting for a login holds.
const WAITING: LoopPhase = LoopPhase::Blocked {
    reason: BlockedReason::NeedsLogin,
};

/// Longer than the renewal task takes to read a login stored while its connection needs
/// one: it reads the store once a minute (`auth_value/login.rs`).
const LOGIN_READ: Duration = Duration::from_secs(61);

/// The connection's name, as the status shows it.
const CONNECTION: &str = "codex";

/// A ChatGPT login with nothing stored in `secrets`, renewed under `host` as a host
/// renews its logins.
fn login_needed(secrets: &Arc<Secrets>, host: &Swansong) -> AuthValue {
    let auth = needing_login(secrets, CONNECTION);
    tokio::spawn(host.interrupt(auth.clone().keep_renewed()));
    auth
}

/// Log in: store a grant the renewal task adopts at its next read.
fn log_in(secrets: &Secrets) {
    store_grant(secrets, CONNECTION, &access_token("acct-1", "plus"));
}

/// An endpoint at `upstream` that authenticates with `auth`.
fn on(upstream: &ScriptedUpstream, auth: &AuthValue) -> crate::inference::api::Endpoint {
    upstream
        .endpoint(Provider::Anthropic, "/v1/messages")
        .with_auth_value(auth.clone())
}

/// The connection named in the session's status as the one it waits on.
fn waiting_on(session: &Session) -> Option<String> {
    match session.status_view("s", &session.status()).condition {
        Condition::Blocked {
            block: Block::NeedsLogin { connection },
        } => connection,
        other => panic!("not waiting for a login: {other:?}"),
    }
}

/// A turn on a connection that needs login sends nothing and waits, `blocked` with
/// reason `needs_login`, at a decision point and with no stall; its status contains the
/// connection. A continue reads the state again and leaves it waiting. Once a grant is
/// stored the turn proceeds by itself, and the upstream is sent the one request.
#[tokio::test(start_paused = true)]
async fn a_turn_waits_for_a_login_and_is_sent_once_one_is_stored() {
    let secrets = Arc::new(Secrets::in_memory());
    let upstream = ScriptedUpstream::answering([Canned::stream(end_turn())]);
    let host = Swansong::new();
    let auth = login_needed(&secrets, &host);
    let (loop_host, runtime, _dir) = start_with(&upstream, |boot| {
        boot.client = Client::new(on(&upstream, &auth), "m", "sys");
    })
    .await;
    let session = Arc::clone(runtime.session());

    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until("the turn waits for a login", || {
            session.loop_phase() == WAITING
        })
        .await;
    assert_eq!(upstream.count(), 0, "{}", upstream.describe());
    assert!(
        session.is_settled(),
        "a wait for a login is a decision point"
    );
    assert!(session.stall().is_none(), "waiting is not a stall");
    assert_eq!(waiting_on(&session).as_deref(), Some(CONNECTION));

    assert_eq!(
        session.request_continue(Default::default()),
        Ok(()),
        "a continue is accepted"
    );
    // Long enough for the continue's read and the renewal task's: the store is empty.
    tokio::time::sleep(LOGIN_READ).await;
    assert_eq!(session.loop_phase(), WAITING, "and the loop still waits");
    assert_eq!(upstream.count(), 0, "{}", upstream.describe());

    log_in(&secrets);
    tokio::time::sleep(LOGIN_READ).await;
    session
        .wait_until("the turn finishes", || {
            session.loop_phase() == LoopPhase::Idle
        })
        .await;
    assert_eq!(upstream.count(), 1, "{}", upstream.describe());
    assert!(session.stall().is_none());
    assert!(session.login_wait().is_none());
    loop_host.shut_down().await;
    host.shut_down().await;
}

/// An interrupt ends the wait: the loop goes idle without a stall and nothing was
/// sent. The next message waits again.
#[tokio::test(start_paused = true)]
async fn an_interrupt_ends_the_wait_and_the_next_message_waits_again() {
    let secrets = Arc::new(Secrets::in_memory());
    let upstream = ScriptedUpstream::answering([Canned::stream(end_turn())]);
    let host = Swansong::new();
    let auth = login_needed(&secrets, &host);
    let (loop_host, runtime, _dir) = start_with(&upstream, |boot| {
        boot.client = Client::new(on(&upstream, &auth), "m", "sys");
    })
    .await;
    let session = Arc::clone(runtime.session());

    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until("the turn waits for a login", || {
            session.loop_phase() == WAITING
        })
        .await;
    session.interrupt(Default::default());
    session
        .wait_until("the loop goes idle", || {
            session.loop_phase() == LoopPhase::Idle
        })
        .await;
    assert!(session.stall().is_none(), "an interrupt is not a stall");
    assert!(session.login_wait().is_none());

    session.submit_turn(SubmittedTurn::new("again", "s2"));
    session
        .wait_until("the next turn waits too", || {
            session.loop_phase() == WAITING
        })
        .await;
    assert_eq!(upstream.count(), 0, "{}", upstream.describe());
    log_in(&secrets);
    tokio::time::sleep(LOGIN_READ).await;
    session
        .wait_until("the turn finishes", || {
            session.loop_phase() == LoopPhase::Idle
        })
        .await;
    assert_eq!(upstream.count(), 1, "{}", upstream.describe());
    loop_host.shut_down().await;
    host.shut_down().await;
}

/// A result triage on a connection that needs login holds its results as a triage
/// without a verdict does, but with no stall and no continue needed: once a grant is
/// stored the triage runs by itself, once, and the held attempt is in its `Triage`.
/// The turn's bash call runs a real process, so the clock is paused only once the
/// triage waits (`upstream_hold.rs`).
#[tokio::test]
async fn a_held_triage_waits_for_a_login_and_triages_once_one_is_stored() {
    let secrets = Arc::new(Secrets::in_memory());
    let main = ScriptedUpstream::new(|n| match n {
        0 => Canned::stream(tool_call("toolu_1", "bash", r#"{"command":"echo hi"}"#)),
        _ => Canned::stream(end_turn()),
    });
    let triage = ScriptedUpstream::answering([Canned::stream(tool_call(
        "toolu_r",
        "retain",
        r#"{"keep":"all"}"#,
    ))]);
    let host = Swansong::new();
    let auth = login_needed(&secrets, &host);
    let (cwd, _dir) = workdir("login-triage");
    let mut boot = boot(&cwd);
    boot.client = Client::new(
        main.endpoint(Provider::Anthropic, "/v1/messages"),
        "m",
        "sys",
    );
    boot.triager = Triager::own(Client::new(on(&triage, &auth), "t", "sys"));
    let runtime = started(boot, &host).await;
    let session = Arc::clone(runtime.session());

    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until("the triage waits for a login", || {
            session.loop_phase() == WAITING
        })
        .await;
    tokio::time::pause();
    assert_eq!(triage.count(), 0, "{}", triage.describe());
    assert!(session.stall().is_none(), "waiting is not a stall");
    assert_eq!(waiting_on(&session).as_deref(), Some(CONNECTION));
    assert!(
        session.snapshot().iter().any(|e| matches!(
            &e.payload,
            Payload::ToolResult {
                wire: WireState::Pending,
                ..
            }
        )),
        "the result is captured and held"
    );

    log_in(&secrets);
    tokio::time::sleep(LOGIN_READ).await;
    session
        .wait_until("the turn finishes", || {
            session.loop_phase() == LoopPhase::Idle
        })
        .await;
    assert_eq!(triage.count(), 1, "{}", triage.describe());
    assert_eq!(main.count(), 2, "{}", main.describe());
    let retries = session
        .snapshot()
        .into_iter()
        .find_map(|e| match e.payload {
            Payload::Triage(triage) if triage.for_result.is_some() => Some(triage.retries),
            _ => None,
        })
        .expect("the result's triage is recorded");
    assert!(
        retries
            .iter()
            .any(|retry| retry.starts_with("held: ") && retry.contains("needs login")),
        "{retries:?}"
    );
    host.shut_down().await;
}
