//! Tests for `keepalive.rs`: the pure predicates a ping is decided from — what
//! `lop_trailing_model_turns` leaves of the prefix, how `prefix_tokens` and
//! `discard_is_affordable` measure it, what `skip_reason` answers with, and the
//! clock and cost readings behind them. The loop that acts on these verdicts is
//! driven against a scripted upstream in the host suite.

use super::*;
use crate::inference::api::KeepaliveError;
use crate::record::log::{AssistantOutput, MessagesOutputBlock};
use crate::record::project::Role;

fn message(role: Role, text: &str) -> WireTurn {
    match role {
        Role::User => WireTurn::text(text),
        Role::Assistant => {
            WireTurn::Assistant(AssistantOutput::Messages(vec![MessagesOutputBlock::Text(
                text.into(),
            )]))
        }
    }
}

fn roles(messages: &[WireTurn]) -> Vec<Role> {
    messages
        .iter()
        .map(|m| match m {
            WireTurn::User(_) => Role::User,
            WireTurn::Assistant(_) => Role::Assistant,
            WireTurn::Breakpoint => unreachable!("no breakpoint in these fixtures"),
        })
        .collect()
}

/// A log parked at a gate (or settled) ends with the model's own output, which some
/// providers reject as input. Everything up to the last user-role message survives.
#[test]
fn lopping_removes_trailing_model_turns() {
    let mut messages = vec![
        message(Role::User, "one"),
        message(Role::Assistant, "two"),
        message(Role::User, "tool result"),
        message(Role::Assistant, "closing prose"),
    ];
    lop_trailing_model_turns(&mut messages);
    assert_eq!(
        roles(&messages),
        vec![Role::User, Role::Assistant, Role::User]
    );

    // Consecutive model turns all go, not just the last one.
    let mut messages = vec![
        message(Role::User, "one"),
        message(Role::Assistant, "two"),
        message(Role::Assistant, "three"),
    ];
    lop_trailing_model_turns(&mut messages);
    assert_eq!(roles(&messages), vec![Role::User]);
}

/// A tail that is already a user message (a tool result mid-turn) is left alone.
#[test]
fn lopping_leaves_a_user_tail_untouched() {
    let original = vec![
        message(Role::User, "one"),
        message(Role::Assistant, "two"),
        message(Role::User, "tool result"),
    ];
    let mut messages = original.clone();
    lop_trailing_model_turns(&mut messages);
    assert_eq!(messages, original);
}

/// The two degenerate logs: nothing but model turns, and nothing at all. Both leave
/// no messages, which is the loop's signal to skip the ping rather than send an
/// empty `messages` array.
#[test]
fn lopping_can_empty_the_messages() {
    let mut all_model = vec![
        message(Role::Assistant, "one"),
        message(Role::Assistant, "two"),
    ];
    lop_trailing_model_turns(&mut all_model);
    assert!(all_model.is_empty());

    let mut empty: Vec<WireTurn> = vec![];
    lop_trailing_model_turns(&mut empty);
    assert!(empty.is_empty());
}

/// The ratio boundary: discarded output is tolerated strictly below one token per
/// hundred prefix tokens, and a ping that generated nothing always passes.
#[test]
fn discard_ratio_boundary() {
    assert!(discard_is_affordable(0, 0));
    assert!(discard_is_affordable(0, 500_000));
    // 100 × 1000 == 100_000 is not strictly less than the prefix.
    assert!(!discard_is_affordable(1_000, 100_000));
    assert!(discard_is_affordable(1_000, 100_001));
    assert!(!discard_is_affordable(1_000, 99_999));
    // The self-scaling ends: a tiny prefix tolerates no discarded output at all.
    assert!(!discard_is_affordable(1, 50));
    // A large prefix absorbs a mandatory-reasoning endpoint's few thousand tokens.
    assert!(discard_is_affordable(4_000, 500_000));
}

/// Prefix size is whatever the endpoint billed as prompt, however it split the
/// prefix across fresh input, cache read, and cache write.
#[test]
fn prefix_tokens_sums_every_prompt_field() {
    let usage = Usage {
        input_tokens: 3,
        output_tokens: 900,
        cache_creation_input_tokens: 20,
        cache_read_input_tokens: 100,
    };
    assert_eq!(prefix_tokens(&usage), 123);
}

/// The retry decision reads the status structurally: a rejected request is rejected
/// identically next tick, while the moment-bound 4xx and everything else retry.
#[test]
fn permanent_classification() {
    let status = |status| KeepaliveError::Status {
        status: Some(status),
        body: "…".into(),
    };
    assert!(status(400).is_permanent());
    assert!(status(404).is_permanent());
    assert!(status(422).is_permanent());
    // A rejected credential can be replaced under a running host (`AuthValue`).
    assert!(!status(401).is_permanent());
    assert!(!status(403).is_permanent());
    assert!(!status(408).is_permanent());
    assert!(!status(429).is_permanent());
    assert!(!status(500).is_permanent());
    assert!(!status(503).is_permanent());
    assert!(
        !KeepaliveError::Status {
            status: None,
            body: "…".into()
        }
        .is_permanent()
    );
    assert!(!KeepaliveError::other("connection reset").is_permanent());
}

/// Believed cold from the last main-prefix request plus the cache lifetime, and not
/// before it; a session that has sent nothing has nothing to lose.
#[test]
fn believed_cold_from_last_touch_plus_lifetime() {
    use crate::record::log::Timestamp;
    use crate::session::keepalive::believed_cold_since;
    let ttl = Duration::from_secs(300);
    let touch = Timestamp(1_000_000);
    assert_eq!(believed_cold_since(None, Timestamp(9_999_999), ttl), None);
    assert_eq!(
        believed_cold_since(Some(touch), Timestamp(1_300_000), ttl),
        None
    );
    assert_eq!(
        believed_cold_since(Some(touch), Timestamp(1_300_001), ttl),
        Some(Timestamp(1_300_000))
    );
}

/// z-ai/glm-5.3-flash on the Z.AI endpoint: $0.15/M prompt, $0.50/M completion,
/// $0.03/M cache read.
fn glm() -> TokenPrices {
    TokenPrices {
        prompt: 0.15e-6,
        completion: 0.50e-6,
        cache_read: 0.03e-6,
    }
}

fn ping(output_tokens: u64, completion_usd: Option<f64>) -> PingCost {
    PingCost::new(output_tokens, completion_usd)
}

/// The priced rule (docs/transport.md): a 10k-token ping (~$0.005) against a 200k
/// prefix, whose cold-read premium is 200k × $0.12/M = $0.024, is affordable; the
/// fixed token ratio would have refused it.
#[test]
fn priced_rule_accepts_the_glm_example() {
    let prices = glm();
    let cost = 10_000.0 * prices.completion;
    assert!(skip_reason(ping(10_000, Some(cost)), 200_000, Some(&prices)).is_none());
    assert!(!discard_is_affordable(10_000, 200_000));
}

/// A ping whose completion cost exceeds half the premium is refused, with the
/// numbers used in the decision.
#[test]
fn priced_rule_refuses_a_ping_costing_over_half_the_premium() {
    let prices = glm();
    // Premium at 200k is $0.024; half is $0.012.
    assert!(skip_reason(ping(23_000, Some(0.0115)), 200_000, Some(&prices)).is_none());
    let why = skip_reason(ping(25_000, Some(0.0125)), 200_000, Some(&prices)).unwrap();
    let KeepaliveSkipReason::Discard {
        output_tokens,
        completion_usd,
        prefix_tokens,
        premium_usd,
    } = why
    else {
        panic!("a discard stance")
    };
    assert_eq!((output_tokens, prefix_tokens), (25_000, 200_000));
    assert_eq!(completion_usd, Some(0.0125));
    assert!((premium_usd.unwrap() - 0.024).abs() < 1e-9);
}

/// Without prices the token-ratio rule applies, and a ping that generated nothing
/// passes either rule.
#[test]
fn unpriced_sessions_fall_back_to_the_token_ratio() {
    assert!(skip_reason(ping(1_000, None), 100_001, None).is_none());
    assert!(skip_reason(ping(1_000, None), 100_000, None).is_some());
    assert!(skip_reason(ping(0, None), 10, None).is_none());
    assert!(skip_reason(ping(0, Some(0.0)), 10, Some(&glm())).is_none());
}

/// The completion cost is the receipt's inline figure when it has one, else the
/// session's completion price over the discarded tokens.
#[test]
fn completion_cost_prefers_the_receipt() {
    use crate::inference::api::{InlineCost, Receipt};
    use crate::session::keepalive::completion_cost;
    let usage = Usage {
        output_tokens: 1_000,
        ..Usage::default()
    };
    let bare = RequestUsage::new(usage.clone());
    assert_eq!(completion_cost(&bare, None), None);
    assert!((completion_cost(&bare, Some(&glm())).unwrap() - 0.0005).abs() < 1e-12);
    let billed = RequestUsage::new(usage).with_receipt(Receipt {
        served_by: None,
        cost: Some(InlineCost {
            total_usd: 0.02,
            prompt_usd: None,
            completion_usd: Some(0.003),
        }),
    });
    assert_eq!(completion_cost(&billed, Some(&glm())), Some(0.003));
}
