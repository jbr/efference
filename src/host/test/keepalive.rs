//! The keepalive loop, driven against a scripted upstream: which ticks send a ping,
//! which skip, and what each records. The pure predicates those decisions read are
//! tested directly in `session/keepalive/test.rs`. [`pinged_session`], [`record_turn`]
//! and [`idle_for`] here are shared with `triage_keepalive.rs`.

use super::*;
use crate::inference::api::{RequestUsage, TokenPrices};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};
use crate::session::keepalive::{CacheLineage, KeepaliveSpec};

/// The main lineage's loop as the runtime spawns it, with the auto envelope.
pub(super) fn main_loop(
    client: Arc<Client>,
    shared: Arc<Session>,
    tools: Vec<Value>,
    ping_at: Duration,
    prices: Option<TokenPrices>,
) -> impl Future<Output = ()> {
    keepalive_loop(
        KeepaliveSpec {
            lineage: CacheLineage::Main,
            client,
            tools,
            ping_at,
            prices,
        },
        shared,
    )
}

/// A session with one user message and one recorded turn of `prefix` prompt tokens,
/// and a client pointed at `upstream`.
pub(super) fn pinged_session(
    upstream: &ScriptedUpstream,
    prefix: u64,
) -> (Arc<Session>, Arc<Client>) {
    use crate::inference::api::Client;
    use crate::record::log::Provider;
    let (shared, _rx) = Session::in_memory();
    shared.append(1, Payload::user("hi")).unwrap();
    record_turn(&shared, prefix);
    let endpoint = upstream.endpoint(Provider::Anthropic, "/v1/messages");
    (
        shared,
        Arc::new(Client::new(endpoint, "claude-opus-5", "sys")),
    )
}

pub(super) fn record_turn(shared: &Session, prefix: u64) {
    shared.record_request(
        RequestOrigin::Turn,
        RequestUsage::new(Usage {
            input_tokens: prefix,
            ..Usage::default()
        }),
    );
}

/// The session as it stands after sitting idle for `idle`: its touch, real-turn and
/// triage clocks set back by that much. The keepalive reads them off `std::time::Instant`,
/// which a paused clock does not move, so a test that needs time to have passed on them
/// sets them back instead of waiting.
pub(super) fn idle_for(shared: &Session, idle: Duration) {
    let back = |at: &mut Option<Instant>| {
        *at = at.map(|at| at.checked_sub(idle).expect("a clock that can be set back"));
    };
    let mut metrics = shared.metrics_for_test().lock().unwrap();
    back(&mut metrics.last_request_at);
    back(&mut metrics.last_real_turn_at);
    back(&mut metrics.last_triage_at);
}

/// Drive a loop already pinging `upstream` through two retryable failures and assert the
/// cadence between them: the checks in the interval after a failure send nothing, and each
/// retry goes out an interval after the failure it answers — not at the check in between,
/// and not two intervals later. `shared` is the session the loop pings for and `ping_at`
/// the interval it was spawned at.
///
/// The scripted failure is a 408 rather than a 5xx: the transport retries the 5xx set
/// itself (`RETRY_STATUSES`, `api/client.rs`), which would put its own attempts and its
/// own backoff between the loop's failure and the reading taken here. A 408 is retryable
/// for the loop — not permanent, and its body names no terminal condition — and costs one
/// request, so the upstream's count is the loop's attempt count.
pub(super) async fn assert_retries_wait_out_the_interval(
    upstream: &ScriptedUpstream,
    shared: &Session,
    ping_at: Duration,
) {
    // Wake this far short of the interval: the retry falls due on it, and the check that
    // sends is the one after.
    let before = Duration::from_millis(500);
    let mut previous: Option<tokio::time::Instant> = None;
    for sent in 1..=2 {
        shared
            .wait_until_with(upstream, &format!("ping {sent} went out"), || {
                upstream.count() == sent
            })
            .await;
        let failed_at = tokio::time::Instant::now();
        if let Some(previous) = previous {
            let gap = failed_at - previous;
            assert!(
                gap >= ping_at,
                "a retry went out {gap:?} after the failure it answers, under {ping_at:?}"
            );
            assert!(
                gap <= ping_at * 2,
                "a retry went out {gap:?} after the failure it answers, over {:?}",
                ping_at * 2
            );
        }
        tokio::time::sleep_until(failed_at + ping_at - before).await;
        assert_eq!(
            upstream.count(),
            sent,
            "the checks after a retryable failure send nothing"
        );
        previous = Some(failed_at);
    }
}

pub(super) fn skipped(shared: &Session) -> Value {
    let state: Value = serde_json::from_str(&shared.state_json()).unwrap();
    state["usage"]["keepalive_skipped"].clone()
}

/// An expensive first ping at a small prefix makes the next tick skip, with the stance
/// in `/state`; the same estimate against a prefix that has grown pings again and
/// clears it. The ticks are the loop's one-second floor, taken on a paused clock; the
/// ping is due at once (`Duration::ZERO`), since the interval is read off
/// `std::time::Instant` and a paused clock does not move it.
#[tokio::test(start_paused = true)]
async fn an_expensive_ping_skips_until_the_prefix_repays_it() {
    let ping_body = r#"{"id":"m","model":"m","usage":{"input_tokens":5000,"output_tokens":10000}}"#;
    let upstream = ScriptedUpstream::new(move |_| Canned::json(200, ping_body));
    let (shared, client) = pinged_session(&upstream, 5_000);
    let task = tokio::spawn(main_loop(
        client,
        Arc::clone(&shared),
        Vec::new(),
        Duration::ZERO,
        None,
    ));
    let sent = |n| upstream.count() == n;
    // The first ping goes out unjudged; the following ticks skip.
    shared
        .wait_until_with(
            &upstream,
            "the first ping went out and the next tick skipped",
            || sent(1) && skipped(&shared).is_object(),
        )
        .await;
    let stance = skipped(&shared);
    assert_eq!(stance["reason"], "discard");
    assert_eq!(stance["output_tokens"], 10_000);
    assert_eq!(stance["prefix_tokens"], 5_000);
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(sent(1), "skipped ticks send nothing");

    // The prefix grows past break-even: 10k discarded tokens need over 1M prefix.
    record_turn(&shared, 2_000_000);
    shared
        .wait_until_with(&upstream, "the next ping went out", || !sent(1))
        .await;
    shared
        .wait_until("the skip stance cleared", || skipped(&shared).is_null())
        .await;
    task.abort();
}

/// A permanent rejection still ends the loop, and the state includes the reason.
#[tokio::test(start_paused = true)]
async fn a_permanent_rejection_ends_the_loop() {
    let upstream = ScriptedUpstream::new(|_| Canned::json(400, r#"{"error":"bad"}"#));
    let (shared, client) = pinged_session(&upstream, 5_000);
    let task = tokio::spawn(main_loop(
        client,
        Arc::clone(&shared),
        Vec::new(),
        Duration::ZERO,
        None,
    ));
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the loop returns")
        .unwrap();
    assert_eq!(upstream.count(), 1);
    let stance = skipped(&shared);
    assert_eq!(stance["reason"], "rejected");
    assert!(stance["detail"].as_str().unwrap().contains("400"));
}

/// A plan's usage limit (a 429 whose body names it) pauses the pings instead of
/// retrying them every tick, with the reset time in the stance; the next real turn
/// resumes them. The pause ends when the real-turn clock reads below what it read at the
/// limit, so the session has been idle for ten minutes first: on `std::time::Instant`
/// readings of microseconds the new turn would not reliably read below them.
#[tokio::test(start_paused = true)]
async fn an_exhausted_limit_pauses_until_the_next_turn() {
    let limit = r#"{"error":{"type":"usage_limit_reached","message":"The usage limit has been reached","resets_at":1791623333,"resets_in_seconds":13597}}"#;
    let ok = r#"{"id":"m","model":"m","usage":{"input_tokens":5000,"output_tokens":1}}"#;
    let upstream = ScriptedUpstream::new(move |n| match n {
        0 => Canned::json(429, limit),
        _ => Canned::json(200, ok),
    });
    let (shared, client) = pinged_session(&upstream, 5_000);
    idle_for(&shared, Duration::from_secs(10 * 60));
    let task = tokio::spawn(main_loop(
        client,
        Arc::clone(&shared),
        Vec::new(),
        Duration::ZERO,
        None,
    ));
    let sent = |n| upstream.count() == n;
    shared
        .wait_until_with(
            &upstream,
            "the first ping went out and the next tick skipped",
            || sent(1) && skipped(&shared).is_object(),
        )
        .await;
    let stance = skipped(&shared);
    assert_eq!(stance["reason"], "exhausted");
    assert_eq!(stance["resets_at"], 1_791_623_333_000u64);
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(sent(1), "paused ticks send nothing");

    record_turn(&shared, 5_000);
    shared
        .wait_until_with(&upstream, "the next ping went out", || !sent(1))
        .await;
    shared
        .wait_until("the skip stance cleared", || skipped(&shared).is_null())
        .await;
    task.abort();
}

/// The check after a retryable failure sends nothing: the loop schedules the next attempt
/// a full ping interval after it, so a failing upstream is sent the context once per
/// interval rather than once per check. The deadline is the loop's own, so a failed
/// request refreshes nothing — the touch clock still reads the time of the last real
/// request, and the session stays inside the idle window throughout.
///
/// On a paused clock: the interval is read off tokio's, the clock the loop's own sleep
/// runs on, while the two session clocks are `std` readings a paused clock does not move
/// and are set back (`idle_for`) instead of waited out.
#[tokio::test(start_paused = true)]
async fn a_transient_failure_waits_out_the_ping_interval() {
    const PING_AT: Duration = Duration::from_secs(8);
    let upstream = ScriptedUpstream::new(|_| Canned::json(408, r#"{"error":"timed out"}"#));
    let (shared, client) = pinged_session(&upstream, 5_000);
    // A minute idle: the ping is due at once, and the thirty-minute cap is nowhere near.
    idle_for(&shared, Duration::from_secs(60));
    let task = tokio::spawn(main_loop(
        client,
        Arc::clone(&shared),
        Vec::new(),
        PING_AT,
        None,
    ));
    assert_retries_wait_out_the_interval(&upstream, &shared, PING_AT).await;
    let (touch, turn) = shared.keepalive_clocks(CacheLineage::Main);
    assert!(
        touch.is_some_and(|t| t >= Duration::from_secs(60)),
        "a failed request refreshes nothing"
    );
    assert!(
        turn.is_some_and(|t| t < Duration::from_secs(30 * 60)),
        "both retries went out inside the idle window"
    );
    task.abort();
}
