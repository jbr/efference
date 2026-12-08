use super::*;

/// The three values the issuer exact-matches. A redirect URI with
/// `127.0.0.1` — which is what the listener actually binds — is refused by the
/// issuer, so the spelling is asserted rather than left to a helper's default.
#[test]
fn the_redirect_uri_is_spelled_the_way_it_was_registered() {
    let uri = format!("http://{REDIRECT_HOST}:{}{CALLBACK_PATH}", PORTS[0]);
    assert_eq!(uri, "http://localhost:1455/auth/callback");
    assert_eq!(PORTS[1], 1457, "the other registered port");
}

/// The authorization query, including the two parameters beyond the standard
/// set. Asserted whole: a missing `codex_cli_simplified_flow` or a narrowed
/// scope produces a grant the registered redirect URIs are not for, and the
/// failure arrives at the browser rather than here.
#[test]
fn the_authorize_url_carries_what_the_issuer_requires() {
    let pkce = pkce::Pkce::generate();
    let url = authorize_url("http://localhost:1455/auth/callback", &pkce, "the-state");

    let (base, query) = url.split_once('?').expect("a query");
    assert_eq!(base, "https://auth.openai.com/oauth/authorize");
    let pairs: std::collections::BTreeMap<String, String> =
        trillium_client::url::form_urlencoded::parse(query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

    assert_eq!(pairs["response_type"], "code");
    assert_eq!(pairs["client_id"], "app_EMoamEEZ73f0CkXaXp7hrann");
    assert_eq!(pairs["redirect_uri"], "http://localhost:1455/auth/callback");
    assert_eq!(
        pairs["scope"],
        "openid profile email offline_access api.connectors.read api.connectors.invoke"
    );
    assert_eq!(pairs["code_challenge_method"], "S256");
    assert_eq!(pairs["code_challenge"], pkce.challenge());
    assert_eq!(pairs["id_token_add_organizations"], "true");
    assert_eq!(pairs["codex_cli_simplified_flow"], "true");
    assert_eq!(pairs["state"], "the-state");
}

/// A JWT segment, signed with nothing: the claims are read, never verified.
fn jwt(claims: &serde_json::Value) -> String {
    use base64::Engine as _;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("header.{payload}.signature")
}

#[test]
fn the_account_and_plan_come_off_the_access_token() {
    let token = jwt(&serde_json::json!({
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "228f6909-0000-0000-0000-000000000000",
            "chatgpt_plan_type": "plus",
        }
    }));
    let (account, plan) = account_of(&token).expect("readable claims");
    assert_eq!(account, "228f6909-0000-0000-0000-000000000000");
    assert_eq!(plan.as_deref(), Some("plus"));
}

/// The account is required — it is sent as `ChatGPT-Account-ID` on every request, so
/// a token without it cannot address the backend and must not be stored as if
/// it could.
#[test]
fn a_token_without_an_account_is_refused() {
    let token = jwt(&serde_json::json!({ "https://api.openai.com/auth": { "amr": ["pop"] } }));
    let error = account_of(&token).expect_err("no account id");
    assert!(error.contains("chatgpt_account_id"), "{error}");
}

#[test]
fn a_token_that_is_not_a_jwt_says_so() {
    let error = account_of("not-a-jwt").expect_err("unreadable");
    assert!(error.contains("JWT"), "{error}");
}

/// A grant as stored: the serde shape is the storage format, so this is what a
/// record written by an earlier build has to keep parsing as.
fn stored(expires_at: Option<u64>) -> Grant {
    serde_json::from_value(serde_json::json!({
        "issuer": ISSUER,
        "tokens": {
            "access_token": "at",
            "token_type": "Bearer",
            "refresh_token": "rt",
            "scope": SCOPE,
            "expires_at": expires_at,
        },
        "account_id": "acct-1",
        "plan": "plus",
    }))
    .expect("the stored shape")
}

fn seconds_from_now(offset: i64) -> u64 {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    now.saturating_add_signed(offset)
}

/// Refresh is scheduled off the token's own `exp`, so it happens before a
/// request is rejected rather than after one is.
#[test]
fn a_grant_is_refreshed_before_it_expires_not_after() {
    assert!(
        !stored(Some(seconds_from_now(60 * 60 * 24))).needs_refresh(),
        "a day out is current"
    );
    assert!(
        stored(Some(seconds_from_now(60 * 30))).needs_refresh(),
        "inside the window, before any rejection"
    );
    assert!(
        stored(Some(seconds_from_now(-1))).needs_refresh(),
        "already past"
    );
    assert!(
        !stored(None).needs_refresh(),
        "no stated expiry is taken as current, not refreshed on every request"
    );
}

/// A grant survives the round trip through the store, under a name that says
/// it is a record rather than a bare secret.
#[test]
fn a_grant_round_trips_through_the_secret_store() {
    let secrets = Secrets::in_memory();
    assert!(
        Grant::load(&secrets, "codex")
            .expect("no grant is not an error")
            .is_none()
    );

    stored(Some(seconds_from_now(60 * 60 * 24)))
        .save(&secrets, "codex")
        .expect("saved");
    let loaded = Grant::load(&secrets, "codex")
        .expect("readable")
        .expect("present");
    assert_eq!(loaded.account_id, "acct-1");
    assert_eq!(loaded.plan.as_deref(), Some("plus"));
    assert_eq!(loaded.issuer, ISSUER);
    assert!(
        secrets.get("oauth:codex").unwrap().is_some(),
        "stored under the record name, not `inference:`"
    );
}

/// An unreadable record is an error rather than "no grant": treating it as
/// absent would start a browser dance and overwrite whatever was there.
#[test]
fn an_unreadable_record_is_not_read_as_a_missing_one() {
    let secrets = Secrets::in_memory();
    secrets.set("oauth:codex", "{not json").expect("stored");
    let error = Grant::load(&secrets, "codex").expect_err("refused");
    assert!(error.contains("oauth:codex"), "{error}");
}

/// The tokens never appear in a log line through Debug.
#[test]
fn a_grant_does_not_debug_print_its_tokens() {
    let printed = format!("{:?}", stored(None));
    assert!(!printed.contains("\"at\""), "{printed}");
    assert!(!printed.contains("rt"), "{printed}");
    assert!(
        printed.contains("acct-1"),
        "the account is not a secret: {printed}"
    );
}

/// A refresh against a scripted issuer answering `status` with `body`, of a grant
/// stored under `codex`.
async fn refreshed(status: u16, body: &'static str) -> Result<Grant, RefreshError> {
    use crate::inference::testing::upstream::{Canned, ScriptedUpstream};
    let issuer = ScriptedUpstream::answering([Canned::json(status, body)]);
    let secrets = Secrets::in_memory();
    let grant = stored(Some(seconds_from_now(60)));
    grant.save(&secrets, "codex").unwrap();
    let issuer_at = Issuer::scripted(issuer.http(), ScriptedUpstream::url("/oauth/token"));
    refresh(&issuer_at, &secrets, "codex", &grant).await
}

/// The issuer refusing the refresh token itself is a refusal, which only a new login
/// repairs: a 401 whatever its body, a code naming the refresh token as expired,
/// reused or invalidated whatever its status, and a 400 `invalid_grant` in any case.
#[tokio::test]
async fn a_refused_refresh_token_is_a_refusal() {
    for (status, body) in [
        (401, ""),
        (
            401,
            r#"{"error":{"message":"Your session has ended.","code":"refresh_token_expired"}}"#,
        ),
        (403, r#"{"error":{"code":"refresh_token_reused"}}"#),
        (400, r#"{"error":"REFRESH_TOKEN_INVALIDATED"}"#),
        (400, r#"{"error":"invalid_grant"}"#),
        (400, r#"{"error":"Invalid_Grant"}"#),
    ] {
        let Err(RefreshError::Refused(why)) = refreshed(status, body).await else {
            panic!("{status} {body} is a refusal");
        };
        assert!(why.contains("efference setup"), "names the remedy: {why}");
    }
    let refused = refreshed(
        401,
        r#"{"error":{"message":"Your session has ended.","code":"refresh_token_expired"}}"#,
    )
    .await;
    assert!(
        matches!(&refused, Err(RefreshError::Refused(why))
            if why.contains("refresh_token_expired (Your session has ended.)")),
        "carries the issuer's words: {refused:?}"
    );
}

/// Everything else may pass on its own: a rate limit, a server error, any other 400,
/// another 4xx with no code about the refresh token, and a body that does not parse.
#[tokio::test]
async fn anything_else_is_temporary() {
    for (status, body) in [
        (429, r#"{"error":"rate_limited"}"#),
        (500, ""),
        (503, "<html>unavailable</html>"),
        (400, r#"{"error":"invalid_request"}"#),
        (403, r#"{"error":{"code":"unsupported_country"}}"#),
        (200, "not json"),
    ] {
        assert!(
            matches!(
                refreshed(status, body).await,
                Err(RefreshError::Temporary(_))
            ),
            "{status} {body} is temporary"
        );
    }
}
