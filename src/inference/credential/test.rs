//! A ChatGPT login's credential under a running host (docs/transport.md): a refused
//! refresh token puts the connection into the needs-login state, after which nothing is
//! sent on it; a login stored meanwhile repairs it; and a provider's rejection of a token
//! that is not near expiry refreshes it. The issuer and the Codex backend are scripted
//! upstreams, in process.

use super::*;
use crate::inference::api::{Client, KeepaliveError, NeedsLogin, SentRequest, ToolChoice};
use crate::inference::chatgpt::test_support::{Stored, access_token, store, token_response};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};
use crate::record::log::RequestOrigin;
use std::time::Duration;

/// The Codex route the backend answers on.
const CODEX: &str = "/backend-api/codex/responses";

/// A completed Responses stream with no output.
const COMPLETED: &str = "event: response.completed\ndata: {\"type\":\"response.completed\",\
    \"response\":{\"id\":\"r\",\"status\":\"completed\",\"output\":[],\
    \"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n";

/// The issuer's refusal of an expired refresh token.
const EXPIRED: &str = r#"{"error":{"message":"Your session has ended. Please log in again.","type":"invalid_request_error","code":"refresh_token_expired"}}"#;

/// The Codex backend's rejection of an access token.
const TOKEN_EXPIRED: &str = r#"{"error":{"message":"Provided authentication token is expired.","code":"token_expired"},"status":401}"#;

/// Inside the hour before expiry, where a grant is due for a refresh.
const DUE: Duration = Duration::from_secs(60);

/// A day out, where a grant is current.
const CURRENT: Duration = Duration::from_secs(60 * 60 * 24);

/// Store a grant under `codex` as account `account`, whose access token expires
/// `expires_in` from now, and return its access token.
fn stored(secrets: &Secrets, account: &str, refresh_token: &str, expires_in: Duration) -> String {
    let token = access_token(account, "plus");
    store(
        secrets,
        "codex",
        Stored {
            access_token: &token,
            refresh_token,
            account,
            expires_in,
        },
    );
    token
}

/// The `codex` connection's cell, as a host loads it, refreshing at `issuer`.
fn loaded(secrets: &Arc<Secrets>, issuer: &ScriptedUpstream) -> AuthValue {
    let issuer = chatgpt::Issuer::scripted(issuer.http(), ScriptedUpstream::url(""));
    chatgpt_login(
        "codex",
        &chatgpt::LoginSource::new(secrets.clone(), "codex", issuer),
    )
    .expect("loads")
    .1
}

/// The `codex` login read from `secrets`, refreshed at OpenAI's own issuer, which no test
/// reaches.
fn openai_source(secrets: &Arc<Secrets>) -> chatgpt::LoginSource {
    chatgpt::LoginSource::new(secrets.clone(), "codex", chatgpt::Issuer::openai())
}

/// A Codex client on `auth`, sending to `backend`.
fn codex_client(backend: &ScriptedUpstream, auth: &AuthValue) -> Client {
    let endpoint = backend
        .endpoint(Provider::OpenAICodex, CODEX)
        .with_auth_value(auth.clone());
    Client::new(endpoint, "gpt-5.6-luna", "sys")
}

/// Wait for the cell to enter the needs-login state (`needed`), or to leave it.
async fn until_login(auth: &AuthValue, needed: bool) {
    let mut watch = auth.watch_login();
    tokio::time::timeout(
        crate::session::testing::HANG_GUARD,
        watch.wait_for(|refusal| refusal.is_some() == needed),
    )
    .await
    .expect("the state moves")
    .expect("the cell lives");
}

/// The night of 2026-12-07: the issuer refuses the stored refresh token at the renewal
/// a host runs at start. The connection needs login from then on, and neither the
/// issuer nor the backend is sent anything more — not by the renewal task's later
/// reads, a turn, a listing, a decisions call, or a keepalive beat.
#[tokio::test(start_paused = true)]
async fn a_refused_refresh_needs_login_and_nothing_more_is_sent() {
    let secrets = Arc::new(Secrets::in_memory());
    stored(&secrets, "acct-1", "rt-1", DUE);
    let issuer = ScriptedUpstream::answering([Canned::json(401, EXPIRED)]);
    let backend = ScriptedUpstream::new(|_| Canned::stream(COMPLETED));
    let auth = loaded(&secrets, &issuer);

    tokio::spawn(auth.clone().keep_renewed());
    until_login(&auth, true).await;
    let needs = auth.needs_login().expect("needs login");
    assert_eq!(needs.connection, "codex");
    assert!(needs.reason.contains("refresh_token_expired"), "{needs}");
    assert!(
        needs
            .reason
            .ends_with("; run `efference connection codex login` to log in again"),
        "names the command that logs in: {needs}"
    );

    // Ten minutes of the renewal task reading the store once a minute.
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;

    let client = codex_client(&backend, &auth);
    let turn = client
        .complete(&[], &[], ToolChoice::auto(), |_| {})
        .await
        .expect_err("a turn is not sent");
    assert_eq!(turn.downcast_ref::<NeedsLogin>(), Some(&needs));

    let listing = client
        .endpoint()
        .probe(&ScriptedUpstream::url("/backend-api/codex/models"))
        .await
        .expect_err("a listing is not sent");
    assert_eq!(listing.downcast_ref::<NeedsLogin>(), Some(&needs));

    let decisions = backend
        .endpoint(Provider::OpenRouter, "/api/v1/messages")
        .with_auth_value(auth.clone())
        .decide("m", &serde_json::Value::Null, &BTreeMap::new())
        .await
        .expect_err("a decisions call is not sent");
    assert_eq!(decisions.downcast_ref::<NeedsLogin>(), Some(&needs));

    let beat = SentRequest::new(Vec::new(), Vec::new(), ToolChoice::auto());
    let messages = Client::new(
        backend
            .endpoint(Provider::Anthropic, "/v1/messages")
            .with_auth_value(auth.clone()),
        "m",
        "sys",
    );
    for client in [client, messages] {
        let skipped = client.keepalive(RequestOrigin::Keepalive, &beat).await;
        assert!(
            matches!(&skipped, Err(KeepaliveError::NeedsLogin(skipped)) if *skipped == needs),
            "a keepalive beat is skipped: {skipped:?}"
        );
    }

    assert_eq!(issuer.count(), 1, "{}", issuer.describe());
    assert_eq!(backend.count(), 0, "{}", backend.describe());
}

/// A 429 from the token endpoint is the moment, not the login: the value stays in
/// place, the connection does not need login, and the next attempt waits out the
/// retry interval rather than following on the next request.
#[tokio::test]
async fn a_rate_limited_refresh_is_temporary() {
    let secrets = Arc::new(Secrets::in_memory());
    let token = stored(&secrets, "acct-1", "rt-1", DUE);
    let issuer = ScriptedUpstream::answering([Canned::json(429, r#"{"error":"rate_limited"}"#)]);
    let auth = loaded(&secrets, &issuer);

    let sent = auth.current().await.expect("the value stays usable");
    assert_eq!(sent.value, format!("Bearer {token}"));
    assert_eq!(auth.needs_login(), None);
    assert!(
        auth.renew_at()
            .is_some_and(|at| at > std::time::SystemTime::now() + Duration::from_secs(4 * 60)),
        "the retry is minutes out"
    );
    auth.current().await.expect("still usable");
    assert_eq!(issuer.count(), 1, "the retry has not come due");
}

/// A login stored while the connection needs login — by `efference setup`, or another
/// host — is adopted at the next minute's read, with no request to the issuer for a
/// grant that is not due, and the next request carries its token and its account.
#[tokio::test(start_paused = true)]
async fn a_replaced_grant_clears_needs_login_within_a_minute() {
    let secrets = Arc::new(Secrets::in_memory());
    stored(&secrets, "acct-1", "rt-1", DUE);
    let issuer = ScriptedUpstream::answering([Canned::json(401, EXPIRED)]);
    let backend = ScriptedUpstream::new(|_| Canned::stream(COMPLETED).without_content_type());
    let auth = loaded(&secrets, &issuer);
    tokio::spawn(auth.clone().keep_renewed());
    until_login(&auth, true).await;

    let token = stored(&secrets, "acct-2", "rt-2", CURRENT);
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(auth.needs_login().is_some(), "not before the minute's read");
    until_login(&auth, false).await;

    codex_client(&backend, &auth)
        .complete(&[], &[], ToolChoice::auto(), |_| {})
        .await
        .expect("the turn is sent");
    let request = &backend.requests()[0];
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {token}").as_str())
    );
    assert_eq!(request.header("chatgpt-account-id"), Some("acct-2"));
    assert_eq!(issuer.count(), 1, "the new grant was not due");
}

/// A token OpenAI revoked early: the backend rejects an access token a day from its
/// expiry. The re-read refreshes it whatever its deadline — exactly one refresh — and
/// the retry carries the new token.
#[tokio::test]
async fn a_rejected_current_token_is_refreshed_once() {
    let secrets = Arc::new(Secrets::in_memory());
    let old = stored(&secrets, "acct-1", "rt-1", CURRENT);
    let new = access_token("acct-1", "pro");
    let issuer = ScriptedUpstream::answering([Canned::json(
        200,
        token_response(&new, "rt-2", Duration::from_secs(60 * 60 * 24 * 10)),
    )]);
    let backend = ScriptedUpstream::answering([
        Canned::json(401, TOKEN_EXPIRED),
        Canned::stream(COMPLETED).without_content_type(),
    ]);
    let auth = loaded(&secrets, &issuer);

    codex_client(&backend, &auth)
        .complete(&[], &[], ToolChoice::auto(), |_| {})
        .await
        .expect("the retry completes the turn");
    assert_eq!(issuer.count(), 1, "{}", issuer.describe());
    let sent: Vec<_> = backend
        .requests()
        .iter()
        .map(|request| {
            request
                .header("authorization")
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(sent, [format!("Bearer {old}"), format!("Bearer {new}")]);
}

/// A refresh that returns a token already inside its own renewal window is not
/// renewed again at once: the renewal task and the next request both find the
/// deadline moved out, and the issuer is asked once.
#[tokio::test(start_paused = true)]
async fn an_already_due_refresh_is_not_renewed_again_at_once() {
    let secrets = Arc::new(Secrets::in_memory());
    stored(&secrets, "acct-1", "rt-1", DUE);
    let short = access_token("acct-1", "plus");
    // Ten minutes: inside the hour before expiry, so due the moment it arrives. A
    // second refresh is refused, which stops a loop of them where an assertion
    // below reads it, rather than spinning with the clock held.
    let issuer = ScriptedUpstream::new(move |n| match n {
        0 => Canned::json(
            200,
            token_response(&short, "rt-2", Duration::from_secs(10 * 60)),
        ),
        _ => Canned::json(401, EXPIRED),
    });
    let auth = loaded(&secrets, &issuer);

    tokio::spawn(auth.clone().keep_renewed());
    tokio::time::timeout(crate::session::testing::HANG_GUARD, async {
        loop {
            let arrived = issuer.arrived();
            tokio::pin!(arrived);
            // Armed before the count is read, so an arrival in between still wakes it.
            arrived.as_mut().enable();
            if issuer.count() > 0 {
                break;
            }
            arrived.await;
        }
    })
    .await
    .expect("the renewal task refreshes the due grant");
    // A renewal step's worth of the task's loop, then a request.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(issuer.count(), 1, "{}", issuer.describe());
    auth.current().await.expect("the refreshed value is usable");
    assert_eq!(issuer.count(), 1, "{}", issuer.describe());
    assert!(
        auth.renew_at()
            .is_some_and(|at| at > std::time::SystemTime::now() + Duration::from_secs(4 * 60)),
        "the next renewal is minutes out"
    );
}

/// The same rejection, with the issuer refusing the refresh: the turn fails as needing
/// login, and the connection needs login from then on.
#[tokio::test]
async fn a_rejection_whose_refresh_is_refused_needs_login() {
    let secrets = Arc::new(Secrets::in_memory());
    stored(&secrets, "acct-1", "rt-1", CURRENT);
    let issuer = ScriptedUpstream::answering([Canned::json(401, EXPIRED)]);
    let backend = ScriptedUpstream::answering([Canned::json(401, TOKEN_EXPIRED)]);
    let auth = loaded(&secrets, &issuer);

    let error = codex_client(&backend, &auth)
        .complete(&[], &[], ToolChoice::auto(), |_| {})
        .await
        .expect_err("the turn fails");
    assert!(error.downcast_ref::<NeedsLogin>().is_some(), "{error}");
    assert!(auth.needs_login().is_some());
    assert_eq!((issuer.count(), backend.count()), (1, 1));
}

/// With no grant stored the connection loads needing login rather than failing to
/// load, so a host starts; a stored record that does not parse still fails.
#[test]
fn no_stored_grant_loads_needing_login() {
    let secrets = Arc::new(Secrets::in_memory());
    let (token, auth) = chatgpt_login("codex", &openai_source(&secrets)).expect("loads");
    assert_eq!(token, "", "no secret to mask");
    let needs = auth.needs_login().expect("needs login");
    assert!(needs.reason.contains("no ChatGPT login stored"), "{needs}");
    assert!(auth.is_login());

    secrets.set("oauth:codex", "{not json").unwrap();
    assert!(chatgpt_login("codex", &openai_source(&secrets)).is_err());
}
