//! Tests for the TCP bind's credential state and the whole stack (docs/web-bind.md), over
//! the same in-memory transport the other daemon tests use — the full stack a TCP conn
//! traverses (gate → public router → `/v1` router), no socket bound. The `gate`,
//! `headers`, and `routes` tests import their helpers from here.

use super::*;
use crate::listeners::handler::handler;
use crate::listeners::handler::{App, Transport};
use crate::session::Session;
use crate::session::submitted::SubmittedTurn;
use tokio::sync::mpsc;
use trillium::Method;
use trillium_testing::TestServer;

/// A throwaway state database path in a directory of its own, so tests never write the
/// real user-scoped file; the directory goes when the returned guard drops.
pub(super) fn scratch_state() -> (PathBuf, tempfile::TempDir) {
    let dir = crate::platform::testing::temp_dir("tcp");
    (dir.path().join("state.db"), dir)
}

/// An armed plaintext-loopback bind under a per-test root, over `state` (a distinct
/// root per test keeps one test's tokens from verifying at another's bind).
pub(super) fn armed_over(root: &str, state: PathBuf) -> Arc<TcpAuth> {
    let (auth, _listener) = arm(
        TcpBind {
            addr: ([127, 0, 0, 1], 0).into(),
            configured: "127.0.0.1:0".into(),
            tls: None,
            public_url: "http://localhost:7777".into(),
            root: Root::new(root),
            open: false,
        },
        state,
    );
    auth
}

/// [`armed_over`] a scratch state database of its own, which stays until the returned
/// guard drops.
pub(super) fn armed(root: &str) -> (Arc<TcpAuth>, tempfile::TempDir) {
    let (state, dir) = scratch_state();
    (armed_over(root, state), dir)
}

/// An `Authorization` value for a script enrolled at `auth`, through the same
/// enrollment the socket's `POST /auth/devices` runs.
pub(super) fn enrolled(auth: &TcpAuth) -> String {
    let enrolled = auth
        .enroll(Kind::Script, "test", Joined::Add)
        .expect("a scratch database takes a row");
    format!("Bearer {}", enrolled.token)
}

fn init(shared: Arc<Session>) -> impl trillium::Handler {
    trillium::Init::new(move |info: trillium::Info| {
        let shared = Arc::clone(&shared);
        async move { info.with_shared_state(shared) }
    })
}

/// The web stack `serve --bind` mounts, from `handler` itself rather than a copy of it,
/// virtually hosted at the bind's public name so the gate's Host check sees what a
/// real conn carries.
pub(super) async fn tcp_server(
    auth: &Arc<TcpAuth>,
) -> (TestServer<impl trillium::Handler>, TurnsGuard) {
    let (shared, turns_rx) = Session::in_memory();
    let server = TestServer::new((
        init(shared),
        handler(
            Transport::Web {
                auth: Arc::clone(auth),
            },
            App::session(std::env::current_dir().unwrap()),
        ),
    ))
    .await
    .with_host("localhost");
    (server, TurnsGuard(turns_rx))
}

/// Keeps the turn-inbox receiver alive for the server's lifetime, so a routed
/// `POST /turns` has a live channel to land on.
pub(super) struct TurnsGuard(#[allow(dead_code)] mpsc::UnboundedReceiver<SubmittedTurn>);

/// A claim secret from a fresh sign-in link at `auth`, the way the page reads it off the
/// fragment.
pub(super) fn link_claim(auth: &TcpAuth) -> String {
    let link = auth.mint_link().expect("a scratch database takes a row");
    link.rsplit_once("#claim=")
        .expect("the claim rides the fragment")
        .1
        .to_string()
}

/// A device token authenticates in the `Authorization` header and nowhere else. A
/// cookie and a query parameter are what a request another site forces could
/// carry — a navigation, a form, an image — so the same value there is refused
/// (docs/web-bind.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_authorization_header_carries_a_token() {
    let (auth, _state) = armed("token-authenticates");
    let (server, _guard) = tcp_server(&auth).await;
    let bearer = enrolled(&auth);
    let token = bearer.strip_prefix("Bearer ").unwrap().to_string();

    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, bearer)
        .await
        .assert_status(200);

    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, "Bearer not-a-token")
        .await
        .assert_status(401);
    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, token.clone())
        .await
        .assert_status(401);
    for name in ["efference-session", "__Host-efference", "token"] {
        server
            .get("/v1/state")
            .with_request_header(KnownHeaderName::Cookie, format!("{name}={token}"))
            .await
            .assert_status(401);
    }
    for query in ["token", "access_token", "bearer"] {
        server
            .get(&format!("/v1/state?{query}={token}"))
            .await
            .assert_status(401);
    }
}

/// No answer the bind gives sets a cookie: the credential leaves a claim in a body,
/// and nothing else on the stack writes one (docs/web-bind.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_sets_a_cookie() {
    let (auth, _state) = armed("no-set-cookie");
    let (server, _guard) = tcp_server(&auth).await;
    let bearer = enrolled(&auth);
    let answers = [
        server
            .post("/pair")
            .with_json_body(&serde_json::json!({ "label": "phone" }))
            .await,
        server
            .post("/pair/claim")
            .with_json_body(&serde_json::json!({ "claim": link_claim(&auth) }))
            .await,
        server
            .post("/pair/claim")
            .with_json_body(&serde_json::json!({ "claim": "not a claim" }))
            .await,
        server
            .get("/v1/state")
            .with_request_header(KnownHeaderName::Authorization, bearer.clone())
            .await,
        server.get("/v1/state").await,
        server
            .get("/files/")
            .with_request_header(KnownHeaderName::Authorization, bearer)
            .await,
        server.get("/").await,
    ];
    for (n, answer) in answers.iter().enumerate() {
        assert!(
            answer.header(KnownHeaderName::SetCookie).is_none(),
            "answer {n} ({:?}) set a cookie",
            answer.status()
        );
    }
}

/// The bind grants no other origin anything: a cross-origin read and a CORS
/// preflight both answer without an `Access-Control-Allow-*` header, so a page
/// on another origin — another port on `localhost` included — can neither read
/// an answer nor send the header a token rides (docs/web-bind.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_grants_another_origin() {
    let (auth, _state) = armed("no-cors");
    let (server, _guard) = tcp_server(&auth).await;
    let bearer = enrolled(&auth);
    let answers = [
        server
            .get("/v1/state")
            .with_request_header(KnownHeaderName::Origin, "http://localhost:3000")
            .with_request_header(KnownHeaderName::Authorization, bearer.clone())
            .await,
        server
            .get("/v1/state")
            .with_request_header(KnownHeaderName::Origin, "https://evil.example")
            .await,
        // The preflight a cross-origin `fetch` carrying the header would send
        // first; browsers attach no credential to it.
        server
            .build(Method::Options, "/v1/state")
            .with_request_header(KnownHeaderName::Origin, "http://localhost:3000")
            .with_request_header(KnownHeaderName::AccessControlRequestMethod, "GET")
            .with_request_header(
                KnownHeaderName::AccessControlRequestHeaders,
                "authorization",
            )
            .await,
        server
            .build(Method::Options, "/pair/claim")
            .with_request_header(KnownHeaderName::Origin, "https://evil.example")
            .with_request_header(KnownHeaderName::AccessControlRequestMethod, "POST")
            .with_request_header(KnownHeaderName::AccessControlRequestHeaders, "content-type")
            .await,
        server
            .build(Method::Options, "/v1/state")
            .with_request_header(KnownHeaderName::Origin, "http://localhost:3000")
            .with_request_header(KnownHeaderName::Authorization, bearer)
            .await,
    ];
    for (n, answer) in answers.iter().enumerate() {
        let granted: Vec<String> = answer
            .response_headers()
            .iter()
            .map(|(name, _)| name.as_ref().to_ascii_lowercase())
            .filter(|name| name.starts_with("access-control-"))
            .collect();
        assert!(
            granted.is_empty(),
            "answer {n} ({:?}) granted {granted:?}",
            answer.status()
        );
    }
}

#[test]
fn host_and_origin_parsing() {
    assert_eq!(host_only("example.ts.net:8443"), "example.ts.net");
    assert_eq!(host_only("example.ts.net"), "example.ts.net");
    assert_eq!(host_only("[::1]:8443"), "[::1]");
    assert_eq!(host_only("[::1]"), "[::1]");
    assert_eq!(origin_host("https://example.ts.net:8443"), "example.ts.net");
    assert_eq!(origin_host("http://localhost:3000"), "localhost");
    assert_eq!(origin_host("null"), "null");
}

/// The arm records whether its listener terminates TLS, which is what HSTS
/// reads (docs/web-bind.md); a plaintext loopback bind is not TLS.
#[test]
fn only_a_tls_arm_is_tls() {
    let (state, _state_dir) = scratch_state();
    let (tls, _listener) = arm(
        TcpBind {
            addr: ([0, 0, 0, 0], 0).into(),
            configured: "0.0.0.0:0".into(),
            tls: Some({
                let pems = tls::testing::pems();
                TlsPem::parse(pems.cert.as_bytes(), pems.key.as_bytes()).unwrap()
            }),
            public_url: "https://host.example:8443".into(),
            root: Root::new("tls-arm"),
            open: false,
        },
        state,
    );
    assert!(tls.is_tls());
    assert!(!armed("plain-arm").0.is_tls());
}

/// The listener binds the address the bind was checked as and never resolves the
/// configured name again: a name that resolves nowhere still binds the checked loopback
/// address, so a resolver whose answer changes after the check cannot move the listener
/// (docs/web-bind.md).
#[tokio::test]
async fn the_listener_binds_the_checked_address_not_the_name() {
    let listener = Listener {
        addr: ([127, 0, 0, 1], 0).into(),
        configured: "no-such-host.invalid:7878".into(),
        tls: None,
        open: false,
    };
    assert_eq!(listener.label(), "no-such-host.invalid:7878 (127.0.0.1:0)");
    let swansong = trillium_tokio::Swansong::new();
    let handle = spawn(
        &listener,
        |conn: Conn| async move { conn.ok("bound") },
        swansong.clone(),
        (),
    )
    .expect("the checked address binds without a lookup");
    let bound = *handle
        .info()
        .await
        .tcp_socket_addr()
        .expect("a TCP listener");
    assert_eq!(bound.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(bound.port(), 0);
    swansong.shut_down().await;
}

/// A TLS listener binds from the checked pair: the TLS acceptor and the QUIC listener
/// on the same port are both built from it.
#[tokio::test]
async fn a_tls_listener_binds_from_the_checked_pair() {
    let listener = Listener {
        addr: ([127, 0, 0, 1], 0).into(),
        configured: "127.0.0.1:0".into(),
        tls: Some({
            let pems = tls::testing::pems();
            TlsPem::parse(pems.cert.as_bytes(), pems.key.as_bytes()).unwrap()
        }),
        open: false,
    };
    let swansong = trillium_tokio::Swansong::new();
    let handle = spawn(
        &listener,
        |conn: Conn| async move { conn.ok("bound") },
        swansong.clone(),
        (),
    )
    .expect("the checked pair binds");
    assert!(handle.info().await.tcp_socket_addr().is_some());
    swansong.shut_down().await;
}

/// A bind to port 0 mints links naming the port it actually bound; a configured
/// public URL with its own port is left as given.
#[test]
fn a_port_zero_bind_mints_links_on_its_bound_port() {
    let (state, _state_dir) = scratch_state();
    let (auth, _listener) = arm(
        TcpBind {
            addr: ([127, 0, 0, 1], 0).into(),
            configured: "127.0.0.1:0".into(),
            tls: None,
            public_url: "http://localhost:0".into(),
            root: Root::new("port-zero"),
            open: false,
        },
        state,
    );
    auth.bound_port(51234);
    assert_eq!(auth.public_base(), "http://localhost:51234");
    assert!(
        auth.mint_link()
            .unwrap()
            .starts_with("http://localhost:51234/#claim=")
    );
    let (configured, _configured_state) = armed("configured-port");
    configured.bound_port(51234);
    assert_eq!(configured.public_base(), "http://localhost:7777");
}

/// Every link is a sign-in of its own: two minted back to back carry different claims,
/// and each collects one token.
#[test]
fn every_link_carries_a_fresh_claim() {
    let (auth, _state) = armed("link-per-mint");
    let first = link_claim(&auth);
    let second = link_claim(&auth);
    assert_ne!(first, second);
    for claim in [first, second] {
        let claim = sign_ins::ClaimSecret::parse(&claim).expect("a claim secret");
        assert!(matches!(
            auth.sign_ins.claim(&claim, SystemTime::now()).unwrap(),
            sign_ins::Claim::Approved {
                joined: Joined::Link,
                ..
            }
        ));
    }
}

/// The tag is checked before the row, and the row is the answer: a token this root
/// minted for an id with no row is refused, and so is an enrolled device's token
/// once its row is deleted, on the very next request (docs/web-bind.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_without_a_row_is_refused() {
    let (auth, _state) = armed("row-is-the-answer");
    let (server, _guard) = tcp_server(&auth).await;

    let rowless = auth.tokens.token(&devices::DeviceId::random());
    assert!(auth.tokens.parse(&rowless).is_some(), "the tag verifies");
    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, format!("Bearer {rowless}"))
        .await
        .assert_status(401);

    let device = auth.enroll(Kind::Browser, "phone", Joined::Code).unwrap();
    let bearer = format!("Bearer {}", device.token);
    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, bearer.clone())
        .await
        .assert_status(200);
    assert!(auth.devices.remove(&device.device.id).unwrap());
    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, bearer)
        .await
        .assert_status(401)
        .assert_body_contains(r#""code":"unauthorized""#);
}

/// A device table that cannot be read refuses a verified token with a `500` rather
/// than a `401`, which a client reads as a bad token and discards. A malformed or
/// forged token is still a `401`: it is refused before the table is consulted, which
/// is what makes its answer the same whatever state the table is in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_table_refuses_without_discarding_the_token() {
    let (state, _state_dir) = scratch_state();
    std::fs::write(&state, "{ not a database").unwrap();
    let auth = armed_over("unreadable-table", state);
    let (server, _guard) = tcp_server(&auth).await;

    let verified = auth.tokens.token(&devices::DeviceId::random());
    server
        .get("/v1/state")
        .with_request_header(KnownHeaderName::Authorization, format!("Bearer {verified}"))
        .await
        .assert_status(500)
        .assert_body_contains(r#""code":"internal""#);

    let mut forged = verified.clone();
    forged.replace_range(forged.len() - 1.., "A");
    if forged == verified {
        forged.replace_range(forged.len() - 1.., "B");
    }
    for token in [forged.as_str(), "efference_short", "not-a-token"] {
        server
            .get("/v1/state")
            .with_request_header(KnownHeaderName::Authorization, format!("Bearer {token}"))
            .await
            .assert_status(401);
    }
    // The shell stays free: an anonymous path never reaches the table.
    server.get("/").await.assert_status(200);
}

/// Composer discovery is a `/v1` route on a session bind too, so the gate guards it
/// before the handler runs (docs/web-bind.md): no credential is a 401, and the
/// enrolled script's token is accepted. The prefix matches no directory, so the
/// answer is a cheap 200 rather than a read of the session's working directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discovery_asks_for_a_token_on_a_session_bind() {
    let (auth, _state) = armed("discovery-session");
    let (server, _guard) = tcp_server(&auth).await;
    let bearer = enrolled(&auth);
    let path = "/v1/discovery/paths?prefix=zzz-no-such-directory/";

    server.get(path).await.assert_status(401);
    server
        .get(path)
        .with_request_header(KnownHeaderName::Authorization, bearer)
        .await
        .assert_status(200);
}
