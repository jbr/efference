//! Logging a connection in through the host (docs/transport.md, docs/control-api.md):
//! `POST /inference/:connection/login` starts OpenAI's device-code flow and
//! `DELETE` cancels it, every client sees the pending code and the last failure, and a
//! login that completes is stored, put in the connection's credential and releases the
//! sessions waiting on it. The issuer is a scripted upstream and time is the paused clock.

use super::needs_login::{NOTHING_STORED, chatgpt_registry, on_codex};
use super::*;
use crate::inference::api::AuthValue;
use crate::inference::chatgpt::test_support::{access_token, store_grant, token_response};
use crate::inference::chatgpt::{Grant, Issuer};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, end_turn};
use crate::platform::secrets::Secrets;
use crate::session::submitted::SubmittedTurn;

/// What the issuer's code request returns: five seconds between polls.
const CODE: &str = r#"{"device_auth_id":"dev-1","user_code":"ABCD-12345","interval":"5"}"#;

/// An issuer for a person who enters the code after `pending` polls: the code, `pending`
/// polls answered "not yet", the poll that succeeds, and the exchange for the account
/// `acct-9`.
fn entered_after(pending: usize) -> ScriptedUpstream {
    ScriptedUpstream::new(move |n| match n {
        0 => Canned::json(200, CODE),
        n if n <= pending => Canned::json(403, ""),
        n if n == pending + 1 => Canned::json(
            200,
            r#"{"authorization_code":"auth-code","code_challenge":"c","code_verifier":"v"}"#,
        ),
        _ => Canned::json(
            200,
            token_response(
                &access_token("acct-9", "pro"),
                "rt-9",
                Duration::from_secs(60 * 60 * 24),
            ),
        ),
    })
}

/// A host whose `codex` connection logs in at `issuer`, its logins kept renewed as a host
/// keeps them.
fn host_logging_in(secrets: &Arc<Secrets>, issuer: &ScriptedUpstream) -> Arc<Host> {
    let issuer = Issuer::scripted(issuer.http(), ScriptedUpstream::url(""));
    let host = Host::new(
        chatgpt_registry(secrets).with_login_issuer(&issuer),
        baseline_env(),
    );
    host.keep_logins_renewed();
    host
}

/// The `codex` row of `GET /inference`.
async fn row(server: &TestServer<impl trillium::Handler>) -> Value {
    let inventory = server.get("/inference").await;
    inventory.assert_status(200);
    json(inventory.body())["connections"][0].clone()
}

/// Adopt a session whose roles all run on `codex`.
async fn adopt_on_codex(host: &Arc<Host>) -> Arc<Session> {
    let (cwd, _dir) = runtime::workdir("device-login");
    let mut boot = runtime::boot(&cwd);
    boot.inference = Some(on_codex());
    host.adopt("one".into(), runtime::started(boot, host.swansong()).await)
        .unwrap();
    host.session("one").unwrap()
}

/// A person starts a login on a connection that has none: the answer carries the code
/// and where to enter it; a second start answers with the same code and asks the issuer
/// for nothing more; the inventory row and the session's topic show it; and once the
/// code is entered the grant is stored, the credential carries the new token and
/// account, and the state clears everywhere.
#[tokio::test(start_paused = true)]
async fn a_login_started_through_the_host_signs_the_connection_in() {
    let secrets = Arc::new(Secrets::in_memory());
    let issuer = entered_after(2);
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;
    let session = adopt_on_codex(&host).await;
    let mut updates = session.subscribe_state();
    assert_eq!(
        row(&server).await["needs_login"]["reason"],
        NOTHING_STORED,
        "it needs login before"
    );

    let started = server.post("/inference/codex/login").await;
    started.assert_status(200);
    let pending = json(started.body());
    assert_eq!(pending["user_code"], "ABCD-12345");
    assert_eq!(
        pending["verification_url"],
        "http://upstream.test/codex/device"
    );
    assert!(
        pending["expires_at"].as_u64().unwrap() > 1_000_000_000_000,
        "unix millis: {pending}"
    );

    let again = server.post("/inference/codex/login").await;
    again.assert_status(200);
    assert_eq!(
        json(again.body()),
        pending,
        "the pending code, not a new one"
    );
    assert_eq!(
        issuer
            .requests()
            .iter()
            .filter(|request| request.target.ends_with("/usercode"))
            .count(),
        1,
        "{}",
        issuer.describe()
    );

    let shown = row(&server).await;
    assert_eq!(shown["pending_login"], pending);
    assert!(shown.get("login_failure").is_none(), "{shown}");
    assert!(
        shown["needs_login"].is_object(),
        "still needs login: {shown}"
    );
    let topic = session.topic_json(Topic::NeedsLogin);
    assert_eq!(topic[0]["pending_login"], pending, "{topic}");

    // The code is entered: the topic empties.
    let topic = loop {
        let update = tokio::time::timeout(Duration::from_secs(5 * 60), updates.recv())
            .await
            .expect("the topic moves")
            .unwrap();
        if update.topic == Topic::NeedsLogin && &*update.json == "[]" {
            break update.json;
        }
    };
    assert_eq!(&*topic, "[]");

    let stored = Grant::load(&secrets, "codex")
        .unwrap()
        .expect("the grant is stored");
    assert_eq!(stored.account_id, "acct-9");
    assert_eq!(stored.tokens.refresh_token(), Some("rt-9"));
    let auth = &host.logins.get("codex").unwrap().auth;
    assert_eq!(
        auth.get(),
        format!("Bearer {}", access_token("acct-9", "pro")),
        "the credential carries the new token"
    );
    assert_eq!(auth.account().as_deref(), Some("acct-9"));
    assert!(auth.needs_login().is_none());
    let shown = row(&server).await;
    assert!(shown.get("pending_login").is_none(), "{shown}");
    assert!(shown.get("login_failure").is_none(), "{shown}");
    assert!(shown.get("needs_login").is_none(), "{shown}");

    // Nothing is polled once the login has finished.
    let sent = issuer.count();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(issuer.count(), sent, "{}", issuer.describe());
    host.swansong().shut_down().await;
}

/// A turn waiting on the connection goes on by itself when the login completes, and the
/// request it sends carries the new token.
#[tokio::test(start_paused = true)]
async fn a_waiting_turn_is_sent_with_the_new_login() {
    let secrets = Arc::new(Secrets::in_memory());
    let issuer = entered_after(1);
    let host = host_logging_in(&secrets, &issuer);
    let auth: AuthValue = host.logins.get("codex").unwrap().auth.clone();
    let provider = ScriptedUpstream::answering([Canned::stream(end_turn())]);
    let (loop_host, runtime, _dir) = upstream_hold::start_with(&provider, |boot| {
        boot.client = Client::new(
            provider
                .endpoint(crate::record::log::Provider::Anthropic, "/v1/messages")
                .with_auth_value(auth.clone()),
            "m",
            "sys",
        );
    })
    .await;
    let session = Arc::clone(runtime.session());
    let server = host_server(&host).await;

    session.submit_turn(SubmittedTurn::new("go", "s1"));
    session
        .wait_until("the turn waits for a login", || {
            session.login_wait().is_some()
        })
        .await;
    assert_eq!(provider.count(), 0, "{}", provider.describe());

    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);
    session
        .wait_until("the turn finishes", || {
            session.loop_phase() == LoopPhase::Idle && provider.count() == 1
        })
        .await;
    let sent = &provider.requests()[0];
    let token = access_token("acct-9", "pro");
    assert!(
        sent.headers
            .iter()
            .any(|(_, values)| values.as_str().is_some_and(|value| value.contains(&token))),
        "the request carries the new token: {:?}",
        sent.headers
    );
    loop_host.shut_down().await;
    host.swansong().shut_down().await;
}

/// A code that is not entered in time ends the login: the row says so, and the issuer is
/// not polled again. A new start clears the failure.
#[tokio::test(start_paused = true)]
async fn an_expired_code_is_the_logins_failure_and_polling_stops() {
    let secrets = Arc::new(Secrets::in_memory());
    // The code, four polls (at 0, 300, 600 and 900 seconds), and then the second code.
    let issuer = ScriptedUpstream::new(|n| match n {
        0 | 5 => Canned::json(
            200,
            r#"{"device_auth_id":"dev-1","user_code":"ABCD-12345","interval":"300"}"#,
        ),
        _ => Canned::json(403, ""),
    });
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;
    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);

    tokio::time::sleep(Duration::from_secs(16 * 60)).await;
    let shown = row(&server).await;
    assert!(shown.get("pending_login").is_none(), "{shown}");
    assert_eq!(
        shown["login_failure"],
        "the code expired before the login finished"
    );
    assert!(shown["needs_login"].is_object(), "{shown}");
    let sent = issuer.count();
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    assert_eq!(issuer.count(), sent, "{}", issuer.describe());

    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);
    let shown = row(&server).await;
    assert!(shown.get("login_failure").is_none(), "cleared: {shown}");
    assert!(shown["pending_login"].is_object(), "{shown}");
    host.swansong().shut_down().await;
}

/// A cancel stops the polling and the row says it was cancelled; a second cancel and a
/// cancel with nothing pending are `404`.
#[tokio::test(start_paused = true)]
async fn a_cancel_stops_the_polling() {
    let secrets = Arc::new(Secrets::in_memory());
    let issuer = entered_after(usize::MAX - 1);
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;

    let nothing = server.delete("/inference/codex/login").await;
    nothing.assert_status(404);
    assert_eq!(json(nothing.body())["code"], "not_found");

    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);
    tokio::time::sleep(Duration::from_secs(12)).await;
    server
        .delete("/inference/codex/login")
        .await
        .assert_status(204);

    let shown = row(&server).await;
    assert!(shown.get("pending_login").is_none(), "{shown}");
    assert_eq!(shown["login_failure"], "cancelled");
    let sent = issuer.count();
    assert!(sent >= 3, "it was polling: {}", issuer.describe());
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(issuer.count(), sent, "{}", issuer.describe());
    server
        .delete("/inference/codex/login")
        .await
        .assert_status(404);
    assert!(Grant::load(&secrets, "codex").unwrap().is_none());
    host.swansong().shut_down().await;
}

/// A poll the issuer answers with another status ends the login with that status.
#[tokio::test(start_paused = true)]
async fn a_poll_status_is_the_logins_failure() {
    let secrets = Arc::new(Secrets::in_memory());
    let issuer = ScriptedUpstream::new(|n| match n {
        0 => Canned::json(200, CODE),
        _ => Canned::json(500, ""),
    });
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;
    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let shown = row(&server).await;
    assert_eq!(
        shown["login_failure"],
        "OpenAI ended the login with status 500"
    );
    assert!(shown.get("pending_login").is_none(), "{shown}");
    host.swansong().shut_down().await;
}

/// A connection that has a login may be logged in again, as another account: the
/// credential carries the new account from then on, and was never in the needs-login
/// state.
#[tokio::test(start_paused = true)]
async fn a_connection_with_a_login_can_switch_accounts() {
    let secrets = Arc::new(Secrets::in_memory());
    store_grant(&secrets, "codex", &access_token("acct-7", "plus"));
    let issuer = entered_after(0);
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;
    let auth = host.logins.get("codex").unwrap().auth.clone();
    assert_eq!(auth.account().as_deref(), Some("acct-7"));
    assert!(row(&server).await.get("needs_login").is_none());

    server
        .post("/inference/codex/login")
        .await
        .assert_status(200);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(auth.account().as_deref(), Some("acct-9"));
    assert_eq!(
        auth.get(),
        format!("Bearer {}", access_token("acct-9", "pro"))
    );
    assert_eq!(
        Grant::load(&secrets, "codex").unwrap().unwrap().account_id,
        "acct-9"
    );
    assert!(row(&server).await.get("pending_login").is_none());
    host.swansong().shut_down().await;
}

/// A connection whose credential is not a login answers `400` naming its kind; an
/// unknown connection is `404`.
#[tokio::test]
async fn only_an_oauth_connection_logs_in() {
    let host = Host::new(one_connection_registry(), baseline_env());
    let server = host_server(&host).await;

    let refused = server.post("/inference/test/login").await;
    refused.assert_status(400);
    let body = json(refused.body());
    assert_eq!(body["code"], "bad_request");
    assert!(
        body["message"].as_str().unwrap().contains("\"env\""),
        "names the kind: {body}"
    );
    server
        .delete("/inference/test/login")
        .await
        .assert_status(404);

    let unknown = server.post("/inference/nobody/login").await;
    unknown.assert_status(404);
    server
        .delete("/inference/nobody/login")
        .await
        .assert_status(404);
    host.swansong().shut_down().await;
}

/// OpenAI not offering device login is its own answer, with the alternative named.
#[tokio::test(start_paused = true)]
async fn a_code_request_the_issuer_does_not_offer_is_refused_with_the_alternative() {
    let secrets = Arc::new(Secrets::in_memory());
    let issuer = ScriptedUpstream::answering([Canned::json(404, "")]);
    let host = host_logging_in(&secrets, &issuer);
    let server = host_server(&host).await;

    let refused = server.post("/inference/codex/login").await;
    refused.assert_status(502);
    let body = json(refused.body());
    assert_eq!(body["code"], "login_unavailable");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("run `efference setup` on the host's machine"),
        "{body}"
    );
    let shown = row(&server).await;
    assert!(shown.get("pending_login").is_none(), "{shown}");
    assert!(shown.get("login_failure").is_none(), "{shown}");
    host.swansong().shut_down().await;
}
