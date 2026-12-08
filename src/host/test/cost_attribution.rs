//! Price a request off the connection that issued it (docs/transport.md): an
//! inline receipt is counted once, a connection with no accounting surface makes no
//! lookup and no undercount, and an eligible lookup — including its retries — uses
//! only its issuer's endpoint and credential.

use super::*;
use crate::curation::spotter::{Circumstances, ForkSpot, Spotter};
use crate::inference::api::Endpoint;
use crate::inference::testing::upstream::{Canned, ScriptedUpstream, events};
use crate::record::log::Provider;

/// A Messages answer that ends the turn, under `id`, with its billed cost inline
/// when the connection reports one.
fn turn_answer(id: &str, cost: Option<f64>) -> String {
    let mut delta = serde_json::json!({
        "type": "message_delta",
        "delta": {"stop_reason": "end_turn"},
        "usage": {"input_tokens": 1, "output_tokens": 1},
    });
    if let Some(cost) = cost {
        delta["usage"]["cost"] = serde_json::json!(cost);
    }
    events(&[
        serde_json::json!({
            "type": "message_start",
            "message": {"id": id, "model": "m", "usage": {"input_tokens": 1, "output_tokens": 0}},
        })
        .to_string(),
        serde_json::json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": ""},
        })
        .to_string(),
        serde_json::json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "text_delta", "text": "ok"},
        })
        .to_string(),
        serde_json::json!({"type": "content_block_stop", "index": 0}).to_string(),
        delta.to_string(),
        serde_json::json!({"type": "message_stop"}).to_string(),
    ])
}

/// A Messages answer that calls the spotter's `spot` tool, under `id`.
fn spot_answer(id: &str) -> String {
    let input = serde_json::to_string(&serde_json::json!({
        "stance": "clear",
        "reason": "fine",
    }))
    .unwrap();
    events(&[
        serde_json::json!({
            "type": "message_start",
            "message": {"id": id, "model": "m", "usage": {"input_tokens": 1, "output_tokens": 0}},
        })
        .to_string(),
        serde_json::json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "tool_use", "id": "c1", "name": "spot", "input": {}},
        })
        .to_string(),
        serde_json::json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": input},
        })
        .to_string(),
        serde_json::json!({"type": "content_block_stop", "index": 0}).to_string(),
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 1},
        })
        .to_string(),
        serde_json::json!({"type": "message_stop"}).to_string(),
    ])
}

fn endpoint(upstream: &ScriptedUpstream, provider: Provider, key: &str) -> Endpoint {
    upstream
        .endpoint(provider, "/v1/messages")
        .with_auth_value(format!("Bearer {key}").into())
}

/// One real turn request through `client`, returned as the usage the loop records.
async fn turn(client: &Client) -> RequestUsage {
    let completion = client
        .complete(&[], &[], ToolChoice::auto(), |_| {})
        .await
        .expect("the scripted turn finalizes");
    client.request_usage(&completion)
}

/// One real spotter request through its own client, returned as the usage the
/// permission judge records.
async fn spot(spotter: &ForkSpot) -> RequestUsage {
    let call = ToolCall::new("bash", "call-1", serde_json::json!({"command": "ls"}));
    let spotting = spotter
        .assess(
            &crate::config::Config::default(),
            &call,
            &Circumstances::default(),
        )
        .await;
    spotting.usage.expect("the spotter's request was answered")
}

fn usage_lines(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("the usage record exists")
        .lines()
        .map(|line| serde_json::from_str(line).expect("each line is JSON"))
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// An inline-priced main connection and an unsupported spotter: the main receipt
/// is counted once and never looked up again, the spotter's id is never sent to a
/// lookup, and neither connection marks the session total an undercount. The
/// receipt alone makes the cost visible, with no boot seed.
///
/// The paused clock runs the whole cost-fetch backoff schedule before anything is
/// asserted, so a regression that spawned a lookup despite the receipt or the
/// missing accounting surface has made — or exhausted — every attempt by then.
#[tokio::test(start_paused = true)]
async fn an_unsupported_spotter_with_an_inline_priced_main_never_looks_up() {
    let cap = crate::platform::testing::capture();
    let main_upstream =
        ScriptedUpstream::answering([Canned::stream(turn_answer("gen-inline-main", Some(0.25)))]);
    let spot_upstream =
        ScriptedUpstream::answering([Canned::stream(spot_answer("gen-unsupported-spot"))]);
    // Every endpoint here carries its upstream's in-process client, so even the
    // hard-coded generation URL cannot leave the test runtime; a lookup would
    // appear in these upstream counts rather than reaching the network.
    let main = Client::new(
        endpoint(&main_upstream, Provider::OpenRouter, "main-key"),
        "m",
        "sys",
    );
    let spotter = ForkSpot::new(
        endpoint(&spot_upstream, Provider::Anthropic, "spot-key"),
        "m",
    );

    let (shared, _turns_rx) = Session::in_memory();
    let (usage_path, _dir) = temp_file("cost-attribution-unsupported.jsonl");
    shared.attach_usage_log(&usage_path);
    assert!(
        !shared.cost_for_test().lock().unwrap().visible,
        "a fresh session starts without cost visibility"
    );

    shared.record_request(RequestOrigin::Turn, turn(&main).await);
    shared.record_request(RequestOrigin::Spot, spot(&spotter).await);

    // `COST_FETCH_DELAYS` is 2, 10, 30, 60, 120 and 300 seconds; the paused clock
    // advances across all of them, so whatever a regression spawned has either
    // priced its request or counted it unpriced before the assertions below.
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    assert_eq!(
        main_upstream.count(),
        1,
        "an inline receipt is not looked up again: {}",
        main_upstream.describe()
    );
    assert_eq!(
        spot_upstream.count(),
        1,
        "a connection with no accounting surface makes no lookup: {}",
        spot_upstream.describe()
    );
    {
        let cell = shared.cost_for_test().lock().unwrap();
        assert!(cell.visible, "a billed receipt enables cost visibility");
        assert!(close(cell.total_usd, 0.25), "total {}", cell.total_usd);
        assert_eq!(cell.unpriced, 0, "no surface is not an undercount");
    }

    // Only the pricing path names a generation id, so any record naming either
    // unique id is a lookup or a pricing failure the test must not allow.
    let leaks: Vec<_> = cap
        .records()
        .into_iter()
        .filter(|record| {
            record.message.contains("gen-unsupported-spot")
                || record.message.contains("gen-inline-main")
        })
        .collect();
    assert!(
        leaks.is_empty(),
        "a skipped lookup still emitted a diagnostic: {leaks:?}"
    );

    let lines = usage_lines(&usage_path);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["origin"], "turn");
    assert_eq!(lines[0]["id"], "gen-inline-main");
    assert_eq!(lines[0]["cost_usd"], 0.25);
    assert_eq!(lines[1]["origin"], "spot");
    assert_eq!(lines[1]["id"], "gen-unsupported-spot");
    assert!(
        lines[1].get("cost_usd").is_none(),
        "the unsupported spotter reports no billed cost: {lines:?}"
    );
}

/// The reverse: the main connection has no accounting surface, and an
/// accounting-capable spotter prices the request it issued. The unsupported main
/// ID is never sent anywhere.
#[tokio::test(start_paused = true)]
async fn a_supported_spotter_prices_a_main_connection_that_cannot() {
    let main_upstream =
        ScriptedUpstream::answering([Canned::stream(turn_answer("gen-main", None))]);
    let spot_upstream = ScriptedUpstream::answering([
        Canned::stream(spot_answer("gen-spot")),
        Canned::json(200, r#"{"data":{"total_cost":0.4}}"#),
    ]);
    let main = Client::new(
        endpoint(&main_upstream, Provider::Anthropic, "main-key"),
        "m",
        "sys",
    );
    let spotter = ForkSpot::new(
        endpoint(&spot_upstream, Provider::OpenRouter, "spot-key"),
        "m",
    );

    let (shared, _turns_rx) = Session::in_memory();
    // The supported spotter connection seeds this at boot; the seed predicate
    // itself is tested in `inference::test`.
    shared.set_cost_visible(true);

    shared.record_request(RequestOrigin::Turn, turn(&main).await);
    shared.record_request(RequestOrigin::Spot, spot(&spotter).await);

    for _ in 0..20 {
        if close(shared.cost_for_test().lock().unwrap().total_usd, 0.4) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    assert_eq!(
        main_upstream.count(),
        1,
        "the unsupported main connection makes no lookup: {}",
        main_upstream.describe()
    );
    let requests = spot_upstream.requests();
    assert_eq!(
        requests.len(),
        2,
        "one spotter request and one lookup: {}",
        spot_upstream.describe()
    );
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/api/v1/generation?id=gen-spot");
    assert_eq!(requests[1].header("authorization"), Some("Bearer spot-key"));
    assert!(
        requests
            .iter()
            .all(|request| !request.target.contains("gen-main")),
        "the unsupported main id reached a lookup: {}",
        spot_upstream.describe()
    );

    let cell = shared.cost_for_test().lock().unwrap();
    assert!(close(cell.total_usd, 0.4), "total {}", cell.total_usd);
    assert_eq!(cell.unpriced, 0);
}

/// Two accounting-capable connections with distinct credentials: each request's
/// lookup — including a retry after a failed attempt — goes to the connection that
/// issued it, with that connection's credential and id, and nowhere else.
#[tokio::test(start_paused = true)]
async fn each_lookup_retries_on_the_connection_that_issued_it() {
    let a_upstream = ScriptedUpstream::new(|n| match n {
        0 => Canned::stream(turn_answer("gen-a", None)),
        1 => Canned::json(500, "{}"),
        _ => Canned::json(200, r#"{"data":{"total_cost":0.1}}"#),
    });
    let b_upstream = ScriptedUpstream::answering([
        Canned::stream(turn_answer("gen-b", None)),
        Canned::json(200, r#"{"data":{"total_cost":0.2}}"#),
    ]);
    let a = Client::new(
        endpoint(&a_upstream, Provider::OpenRouter, "key-a"),
        "m",
        "sys",
    );
    let b = Client::new(
        endpoint(&b_upstream, Provider::OpenRouter, "key-b"),
        "m",
        "sys",
    );

    let (shared, _turns_rx) = Session::in_memory();
    shared.set_cost_visible(true);
    shared.record_request(RequestOrigin::Turn, turn(&a).await);
    shared.record_request(RequestOrigin::Spot, turn(&b).await);

    for _ in 0..20 {
        let settled = {
            let cell = shared.cost_for_test().lock().unwrap();
            cell.unpriced == 0 && cell.total_usd > 0.29
        };
        if settled {
            break;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    let a_requests = a_upstream.requests();
    assert_eq!(
        a_requests.len(),
        3,
        "one request and two lookup attempts: {}",
        a_upstream.describe()
    );
    assert_eq!(a_requests[0].method, "POST");
    for attempt in &a_requests[1..] {
        assert_eq!(attempt.method, "GET");
        assert_eq!(attempt.target, "/api/v1/generation?id=gen-a");
        assert_eq!(attempt.header("authorization"), Some("Bearer key-a"));
        assert!(
            !attempt.target.contains("gen-b"),
            "another connection's id reached this issuer: {}",
            a_upstream.describe()
        );
    }
    assert_eq!(a_requests[0].header("authorization"), Some("Bearer key-a"));

    let b_requests = b_upstream.requests();
    assert_eq!(b_requests.len(), 2, "{}", b_upstream.describe());
    assert_eq!(b_requests[1].target, "/api/v1/generation?id=gen-b");
    assert_eq!(b_requests[1].header("authorization"), Some("Bearer key-b"));

    let cell = shared.cost_for_test().lock().unwrap();
    assert!(close(cell.total_usd, 0.3), "total {}", cell.total_usd);
    assert_eq!(cell.unpriced, 0);
}

/// One eligible lookup that exhausts its retries still counts its request
/// `unpriced`, while the other connection's lookup prices its own request. Every
/// attempt keeps the issuer's credential and id.
#[tokio::test(start_paused = true)]
async fn an_eligible_exhausted_lookup_counts_only_its_own_request() {
    let a_upstream = ScriptedUpstream::new(|n| match n {
        0 => Canned::stream(turn_answer("gen-a", None)),
        _ => Canned::json(500, "{}"),
    });
    let b_upstream = ScriptedUpstream::answering([
        Canned::stream(turn_answer("gen-b", None)),
        Canned::json(200, r#"{"data":{"total_cost":0.2}}"#),
    ]);
    let a = Client::new(
        endpoint(&a_upstream, Provider::OpenRouter, "key-a"),
        "m",
        "sys",
    );
    let b = Client::new(
        endpoint(&b_upstream, Provider::OpenRouter, "key-b"),
        "m",
        "sys",
    );

    let (shared, _turns_rx) = Session::in_memory();
    shared.set_cost_visible(true);
    shared.record_request(RequestOrigin::Turn, turn(&a).await);
    shared.record_request(RequestOrigin::Spot, turn(&b).await);

    for _ in 0..30 {
        let settled = {
            let cell = shared.cost_for_test().lock().unwrap();
            cell.unpriced == 1 && cell.total_usd > 0.19
        };
        if settled {
            break;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    let a_requests = a_upstream.requests();
    assert_eq!(
        a_requests.len(),
        7,
        "one request and the whole lookup schedule: {}",
        a_upstream.describe()
    );
    for attempt in &a_requests[1..] {
        assert_eq!(attempt.target, "/api/v1/generation?id=gen-a");
        assert_eq!(attempt.header("authorization"), Some("Bearer key-a"));
    }
    let b_requests = b_upstream.requests();
    assert_eq!(b_requests.len(), 2, "{}", b_upstream.describe());
    assert_eq!(b_requests[1].target, "/api/v1/generation?id=gen-b");
    assert_eq!(b_requests[1].header("authorization"), Some("Bearer key-b"));

    let cell = shared.cost_for_test().lock().unwrap();
    assert!(close(cell.total_usd, 0.2), "total {}", cell.total_usd);
    assert_eq!(cell.unpriced, 1);
}

/// The issuing connection — with its URL and authorization — stays in memory: the
/// persisted usage line carries the request's id, origin, counts and receipt only,
/// and reads back unchanged.
#[test]
fn the_issuing_connection_is_not_written_to_the_usage_record() {
    let (usage_path, _dir) = temp_file("cost-attribution-persisted.jsonl");
    let (shared, _turns_rx) = Session::in_memory();
    shared.attach_usage_log(&usage_path);
    let endpoint = Endpoint::at(Provider::OpenRouter, "https://openrouter.ai/api/v1")
        .with_auth_value("Bearer super-secret".into());
    shared.record_request(
        RequestOrigin::Turn,
        RequestUsage::new(Usage::default())
            .with_id("gen-persisted")
            .with_issuing_endpoint(endpoint),
    );

    let text = std::fs::read_to_string(&usage_path).expect("the usage record exists");
    assert!(
        !text.contains("super-secret"),
        "the credential was persisted: {text}"
    );
    assert!(
        !text.contains("openrouter.ai"),
        "the issuing endpoint was persisted: {text}"
    );
    let [line] = usage_lines(&usage_path).try_into().expect("one line");
    assert!(line.get("issuing_endpoint").is_none(), "{line}");
    let parsed: UsageLine = serde_json::from_value(line.clone()).expect("the line reads back");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), line);
}
