use super::*;
use crate::inference::chatgpt::test_support::{access_token, token_response};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};

/// The issuer's answer to a code request, as the probe of 2026-12-07 returned it.
fn code() -> Canned {
    Canned::json(
        200,
        r#"{"device_auth_id":"dev-1","user_code":"ABCD-12345","interval":"5"}"#,
    )
}

/// The issuer's answer to a poll once the code was entered.
fn entered() -> Canned {
    Canned::json(
        200,
        r#"{"authorization_code":"auth-code","code_challenge":"c","code_verifier":"verifier"}"#,
    )
}

/// The issuer's answer to the exchange.
fn tokens() -> Canned {
    Canned::json(
        200,
        token_response(
            &access_token("acct-9", "pro"),
            "rt-new",
            Duration::from_secs(60 * 60 * 24),
        ),
    )
}

/// An issuer answering `script`'s requests in order.
fn scripted(script: impl IntoIterator<Item = Canned>) -> (ScriptedUpstream, Issuer) {
    let upstream = ScriptedUpstream::answering(script);
    let issuer = Issuer::scripted(upstream.http(), ScriptedUpstream::url(""));
    (upstream, issuer)
}

/// A code, two polls before it is entered, the poll after it, and the exchange: a grant
/// for the account the new token names. The requests are the ones Codex CLI sends, and
/// the polls are an interval apart.
#[tokio::test(start_paused = true)]
async fn a_code_entered_after_two_polls_becomes_a_grant() {
    let (upstream, issuer) = scripted([
        code(),
        Canned::json(403, ""),
        Canned::json(404, ""),
        entered(),
        tokens(),
    ]);

    let code = request_code(&issuer).await.expect("a code");
    assert_eq!(code.user_code, "ABCD-12345");
    assert_eq!(
        code.verification_url, "http://upstream.test/codex/device",
        "the page the code is entered on"
    );
    assert_eq!(code.interval, Duration::from_secs(5));

    let started = tokio::time::Instant::now();
    let grant = complete(&issuer, &code).await.expect("a grant");
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(10),
        "an interval apart"
    );
    assert_eq!(grant.account_id, "acct-9");
    assert_eq!(grant.plan.as_deref(), Some("pro"));
    assert_eq!(grant.tokens.refresh_token(), Some("rt-new"));
    assert_eq!(grant.issuer, crate::inference::chatgpt::ISSUER);

    let requests = upstream.requests();
    let targets: Vec<(&str, &str)> = requests
        .iter()
        .map(|request| (request.method.as_str(), request.target.as_str()))
        .collect();
    assert_eq!(
        targets,
        [
            ("POST", "/api/accounts/deviceauth/usercode"),
            ("POST", "/api/accounts/deviceauth/token"),
            ("POST", "/api/accounts/deviceauth/token"),
            ("POST", "/api/accounts/deviceauth/token"),
            ("POST", "/oauth/token"),
        ]
    );
    assert_eq!(
        requests[0].json(),
        serde_json::json!({ "client_id": CLIENT_ID })
    );
    let poll = serde_json::json!({ "device_auth_id": "dev-1", "user_code": "ABCD-12345" });
    for request in &requests[1..4] {
        assert_eq!(request.json(), poll);
    }
    // The exchange is form-encoded, with the issuer's own verifier and the device flow's
    // redirect URI.
    let exchange = &requests[4];
    assert_eq!(
        exchange.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let form: std::collections::BTreeMap<String, String> =
        trillium_client::url::form_urlencoded::parse(exchange.body.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "auth-code");
    assert_eq!(form["code_verifier"], "verifier");
    assert_eq!(form["client_id"], CLIENT_ID);
    assert_eq!(
        form["redirect_uri"],
        "http://upstream.test/deviceauth/callback"
    );
}

/// A code that is never entered ends the login when its window lapses, and nothing is
/// polled after that.
#[tokio::test(start_paused = true)]
async fn a_code_never_entered_expires_and_polling_stops() {
    let upstream = ScriptedUpstream::new(|n| match n {
        0 => Canned::json(
            200,
            r#"{"device_auth_id":"dev-1","user_code":"ABCD-12345","interval":"300"}"#,
        ),
        _ => Canned::json(403, ""),
    });
    let issuer = Issuer::scripted(upstream.http(), ScriptedUpstream::url(""));
    let code = request_code(&issuer).await.expect("a code");

    let started = tokio::time::Instant::now();
    assert_eq!(complete(&issuer, &code).await.unwrap_err(), Ended::Expired);
    assert_eq!(started.elapsed(), CODE_WINDOW, "the default window");
    // At 0, 300, 600 and 900 seconds, the last at the deadline.
    assert_eq!(upstream.count(), 1 + 4, "{}", upstream.describe());
    tokio::time::sleep(CODE_WINDOW).await;
    assert_eq!(
        upstream.count(),
        1 + 4,
        "nothing is polled after the expiry"
    );
}

/// A status other than "not yet" ends the login with that status.
#[tokio::test(start_paused = true)]
async fn another_poll_status_ends_the_login() {
    let (upstream, issuer) = scripted([code(), Canned::json(403, ""), Canned::json(500, "")]);
    let code = request_code(&issuer).await.unwrap();
    let ended = complete(&issuer, &code).await.unwrap_err();
    assert_eq!(
        ended,
        Ended::Failed("OpenAI ended the login with status 500".into())
    );
    assert_eq!(upstream.count(), 3);
}

/// An exchange the issuer refuses ends the login with its words, and stores nothing.
#[tokio::test(start_paused = true)]
async fn a_refused_exchange_ends_the_login() {
    let (_, issuer) = scripted([
        code(),
        entered(),
        Canned::json(400, r#"{"error":"invalid_grant"}"#),
    ]);
    let code = request_code(&issuer).await.unwrap();
    let Err(Ended::Failed(why)) = complete(&issuer, &code).await else {
        panic!("the exchange was refused");
    };
    assert!(
        why.starts_with("exchanging the authorization code"),
        "{why}"
    );
    assert!(why.contains("400"), "{why}");
}

/// A `404` from the code request means OpenAI offers no device login; any other status is
/// a failure with its number.
#[tokio::test]
async fn a_code_request_is_refused_by_status() {
    let (_, issuer) = scripted([Canned::json(404, "")]);
    assert_eq!(
        request_code(&issuer).await.unwrap_err(),
        RequestError::NotOffered
    );

    let (_, issuer) = scripted([Canned::json(503, "")]);
    let Err(RequestError::Failed(why)) = request_code(&issuer).await else {
        panic!("a failure");
    };
    assert!(why.contains("status 503"), "{why}");

    let (_, issuer) = scripted([Canned::json(200, "not json")]);
    assert!(matches!(
        request_code(&issuer).await,
        Err(RequestError::Failed(_))
    ));
}

/// The code is read under either spelling and the interval as a string or a number; an
/// interval of nothing is the default, and one of zero is raised to the shortest.
#[tokio::test]
async fn the_answer_is_read_as_codex_reads_it() {
    for (body, interval) in [
        (
            r#"{"device_auth_id":"d","usercode":"AAAA-BBBBB","interval":"7"}"#,
            7,
        ),
        (
            r#"{"device_auth_id":"d","user_code":"AAAA-BBBBB","interval":9}"#,
            9,
        ),
        (r#"{"device_auth_id":"d","user_code":"AAAA-BBBBB"}"#, 5),
        (
            r#"{"device_auth_id":"d","user_code":"AAAA-BBBBB","interval":"0"}"#,
            1,
        ),
    ] {
        let (_, issuer) = scripted([Canned::json(200, body)]);
        let code = request_code(&issuer).await.expect(body);
        assert_eq!(code.user_code, "AAAA-BBBBB", "{body}");
        assert_eq!(code.interval, Duration::from_secs(interval), "{body}");
    }
}

/// The issuer's stated expiry is the window when it is a time still ahead; otherwise the
/// code lasts the default window.
#[test]
fn the_stated_expiry_is_the_window_when_it_is_ahead() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let default = (now + CODE_WINDOW, CODE_WINDOW);
    // 1_800_000_000 is 2027-01-15T08:00:00Z.
    assert_eq!(
        window(Some("2027-01-15T08:10:00Z"), now),
        (now + Duration::from_secs(600), Duration::from_secs(600))
    );
    assert_eq!(
        window(Some("2027-01-15T08:10:00.123456+00:00"), now),
        (now + Duration::from_secs(600), Duration::from_secs(600))
    );
    assert_eq!(
        window(Some("2027-01-15T07:59:00Z"), now),
        default,
        "already past"
    );
    assert_eq!(window(Some("soon"), now), default, "unreadable");
    assert_eq!(window(None, now), default);
}

/// The issuer's identifier for the login stays out of a log line.
#[test]
fn a_code_does_not_debug_print_the_login_id() {
    let code = DeviceCode {
        device_auth_id: "dev-secret-id".into(),
        user_code: "ABCD-12345".into(),
        verification_url: "https://auth.openai.com/codex/device".into(),
        interval: Duration::from_secs(5),
        expires_at: SystemTime::UNIX_EPOCH,
        window: CODE_WINDOW,
    };
    let printed = format!("{code:?}");
    assert!(!printed.contains("dev-secret-id"), "{printed}");
    assert!(printed.contains("ABCD-12345"), "{printed}");
}
