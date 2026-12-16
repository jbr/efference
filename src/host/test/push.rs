//! The `/v1/push` routes (docs/web-push.md).
//!
//! The store these routes write is machine-scoped by construction, so what is
//! asserted here is what the *router* does — validation, status codes, the error
//! envelope — and the store's own behaviour is left to `platform/push/test.rs`,
//! which injects a path. `GET /v1/push` is asserted against a real root, since the
//! key it answers with is derived from one. What the router only passes along — the
//! caption a settled turn or a gate is announced with — is in
//! `session/push/test.rs`.

use super::*;
use base64::Engine;

/// `GET /v1/push` returns the derived VAPID public key in exactly the encoding
/// `applicationServerKey` takes: base64url of the uncompressed X9.62 point. It is
/// the same derivation the sender signs with, which is what makes a subscription
/// created against it verifiable. Without a root there is no signing key to hand
/// out, and the route says so in the typed envelope rather than inventing one.
///
/// Both branches are one test because the difference between them is the *process
/// environment*, which is shared: two tests toggling `EFFERENCE_ROOT_SECRET`
/// concurrently would each read the other's setting. Nothing else in this suite
/// reads that variable, so one test owning it for its duration is sound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn push_key_is_the_derived_vapid_public_key() {
    let (shared, _turns_rx) = Session::in_memory();
    let server = test_server(&shared).await;

    crate::platform::auth::Root::install(Some(crate::platform::auth::Root::new("a test root")));
    let conn = server.get("/v1/push").await;
    conn.assert_status(200);
    // The whole body: one key, the encoded point, and nothing around it.
    assert_eq!(
        conn.body(),
        format!(
            r#"{{"key":"{}"}}"#,
            crate::platform::push::public_key(
                &crate::platform::auth::Root::new("a test root").vapid_key()
            )
        )
    );
    conn.assert_json_body_with(|body: &Value| {
        let key = body["key"].as_str().expect("a key string");
        assert_eq!(
            key,
            crate::platform::push::public_key(
                &crate::platform::auth::Root::new("a test root").vapid_key()
            )
        );
        let point = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(key)
            .expect("base64url");
        assert_eq!(point.len(), 65, "uncompressed X9.62");
        assert_eq!(point[0], 0x04, "the uncompressed point tag");
    });

    // No active session is required to enroll. Both bindings serve the same key.
    let host = Host::new(crate::inference::InferenceRegistry::empty(), baseline_env());
    let hosted = host::host_server(&host).await;
    let key = hosted.get("/v1/push").await;
    key.assert_status(200);
    assert_eq!(key.body(), conn.body());

    crate::platform::auth::Root::install(None);
    let conn = server.get("/v1/push").await;
    conn.assert_status(500);
    conn.assert_json_body_with(|body: &Value| assert_eq!(body["code"], "internal"));
}

/// A body that is not the browser's `PushSubscription.toJSON()` shape is refused,
/// so nothing partial is written to the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_subscription_is_refused() {
    let (shared, _turns_rx) = Session::in_memory();
    let server = test_server(&shared).await;
    for body in [
        "{}",
        r#"{"endpoint":"https://push.example.net/p/a"}"#,
        r#"{"endpoint":"https://push.example.net/p/a","keys":{"p256dh":"x"}}"#,
        "not json",
    ] {
        let conn = server.post("/v1/push/subscriptions").with_body(body).await;
        conn.assert_status(400);
        conn.assert_json_body_with(|answer: &Value| {
            assert_eq!(answer["code"], "bad_request", "refusing {body}");
        });
    }
}

/// An unsubscribe without an endpoint is a bad request: the endpoint *is* the
/// subscription's identity, so there is nothing to act on without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsubscribe_without_an_endpoint_is_refused() {
    let (shared, _turns_rx) = Session::in_memory();
    let server = test_server(&shared).await;
    let conn = server
        .delete("/v1/push/subscriptions")
        .with_body("{}")
        .await;
    conn.assert_status(400);
    conn.assert_json_body_with(|answer: &Value| assert_eq!(answer["code"], "bad_request"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn push_subscription_routes_need_no_session() {
    let host = Host::new(crate::inference::InferenceRegistry::empty(), baseline_env());
    let server = host::host_server(&host).await;
    let path = "/v1/push/subscriptions";
    server.post(path).with_body("{}").await.assert_status(400);
    server.delete(path).with_body("{}").await.assert_status(400);
}
