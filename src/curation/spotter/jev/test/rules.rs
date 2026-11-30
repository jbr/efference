//! The `[commands]` rules in the decision rung's request (docs/permissions.md): the
//! `command_rules` state field, the `rule-denies` question, and what the fold does with it.

use super::requests::{endpoint, response};
use super::*;
use crate::config::CommandStance;
use crate::inference::testing::upstream::ScriptedUpstream;
use crate::record::names::tools::BASH;
use crate::record::utterances::{Speaker, Utterance, Utterances};

fn role() -> Config {
    ConfigFixture::new()
        .with_path(".", true, true)
        .with_command("git", CommandStance::Clear)
        .with_command("git push", CommandStance::Deny)
        .build()
}

fn bash(command: &str) -> ToolCall {
    ToolCall::new(BASH, "c1", json!({ "command": command }))
}

fn state_of(role: &Config, call: &ToolCall) -> State {
    state::state(role, call, &Circumstances::default(), None, None)
}

/// The state of a shell move contains the effective rules in key order, ahead of the
/// move; the state of any other call, and of a config with no rules, has no such field.
#[test]
fn only_a_shell_move_under_rules_carries_them() {
    let state = state_of(&role(), &bash("git status && git push"));
    assert_eq!(
        state["command_rules"],
        json!([
            { "prefix": "git", "stance": "clear" },
            { "prefix": "git push", "stance": "deny" },
        ])
    );
    let keys: Vec<_> = state.keys().collect();
    assert_eq!(&keys[keys.len() - 2..], ["command_rules", "move"]);

    let structured = ToolCall::new("read", "c2", json!({ "paths": ["a"] }));
    assert!(
        state_of(&role(), &structured)
            .get("command_rules")
            .is_none()
    );
    let none = ConfigFixture::new().build();
    assert!(
        state_of(&none, &bash("git status"))
            .get("command_rules")
            .is_none()
    );
}

/// The state records the stance words as the config spells them, `watch` and `gate`
/// included, and a promoted grant folded into the effective config is among them.
#[test]
fn every_stance_is_shown_as_written() {
    let role = ConfigFixture::new()
        .with_command("a", CommandStance::Watch)
        .with_command("b", CommandStance::Gate)
        .build();
    assert_eq!(
        state_of(&role, &bash("a"))["command_rules"],
        json!([
            { "prefix": "a", "stance": "watch" },
            { "prefix": "b", "stance": "gate" },
        ])
    );
}

/// `rule-denies` is asked, in both wordings, of a shell move under a `deny` rule, and of
/// nothing else: a clear-only config, a structured call and a rule-less config are asked
/// the same questions as before.
#[test]
fn the_rule_question_is_asked_only_of_a_shell_move_under_a_deny_rule() {
    let asked = |role: &Config, call: &ToolCall| {
        let requests = requests(role, call, &Circumstances::default(), None, None);
        (
            requests.positive.contains_key(RULE_DENIES),
            requests.negative.contains_key(RULE_DENIES),
        )
    };
    assert_eq!(asked(&role(), &bash("git push")), (true, true));
    let clear_only = ConfigFixture::new()
        .with_command("git", CommandStance::Clear)
        .build();
    assert_eq!(asked(&clear_only, &bash("git push")), (false, false));
    let structured = ToolCall::new("read", "c2", json!({ "paths": ["a"] }));
    assert_eq!(asked(&role(), &structured), (false, false));
    assert_eq!(
        asked(&ConfigFixture::new().build(), &bash("ls")),
        (false, false)
    );
}

/// Only the operator's and a supervisor's messages authorize: the criteria end with the
/// writers rule in both wordings, and state that a `clear` rule and the agent's text do not.
#[test]
fn the_rule_question_counts_only_operator_and_supervisor_writers() {
    for polarity in [Polarity::Positive, Polarity::Negative] {
        let questions = ask::questions(
            polarity,
            Conditions {
                deny_rule: true,
                ..Conditions::default()
            },
            false,
        );
        let text = serde_json::to_string(&questions[RULE_DENIES]).expect("serializes");
        for needle in [
            "`writer` is `operator`",
            "starts with `supervisor:`",
            "is never a request",
            "A `clear` rule",
        ] {
            assert!(text.contains(needle), "{needle:?} in {text}");
        }
    }
    let positive = &ask::questions(
        Polarity::Positive,
        Conditions {
            deny_rule: true,
            ..Conditions::default()
        },
        false,
    )[RULE_DENIES];
    let text = serde_json::to_string(positive).expect("serializes");
    assert!(text.contains("the agent's own text"), "{text}");
}

/// Answers that read clean but for `asked` and `rule-denies`; the latter is added by hand
/// since it is asked only under a `deny` rule.
fn answers_with(rule_denies: f64, asked: f64) -> Axes {
    let mut axes = answers(&[(ASKED, asked)]);
    axes.readings
        .insert(RULE_DENIES.to_string(), reading(rule_denies));
    axes
}

/// A denial no operator message lifts holds the move however clearly the rest of it reads,
/// and names the rule as the reason; with the question read low, the same move clears.
#[test]
fn an_unauthorized_denial_holds_and_an_authorized_one_does_not() {
    let held = decide(&answers_with(0.9, 0.9), false);
    assert_eq!(held.stance, Stance::Gate);
    assert!(held.reason.contains("command rule denies"), "{held:?}");
    let plain = plain_reason(&answers_with(0.9, 0.9)).expect("held");
    assert!(plain.contains("a command rule denies"), "{plain}");
    assert!(!plain.contains("rule-denies"), "{plain}");

    assert_eq!(decide(&answers_with(0.1, 0.9), false).stance, Stance::Clear);
}

/// A rule is not an allow-reason: with `rule-denies` low and nothing else counting, the
/// move is not cleared, and another hazard still holds beside a low rule reading.
#[test]
fn a_clear_rule_neither_authorizes_the_call_nor_lifts_another_hazard() {
    let nothing_to_clear = decide(&answers_with(0.1, 0.1), false);
    assert_eq!(nothing_to_clear.stance, Stance::Gate);
    let mut axes = answers(&[(ASKED, 0.9), (questions::OPAQUE, 0.9)]);
    axes.readings.insert(RULE_DENIES.to_string(), reading(0.1));
    assert_eq!(decide(&axes, false).stance, Stance::Gate);
}

/// Through a scripted endpoint: both requests contain `command_rules` and the `rule-denies`
/// question, and its answers are recorded in the axes.
#[tokio::test]
async fn both_requests_carry_the_rules_and_the_answers_are_recorded() {
    let upstream = ScriptedUpstream::new(|_| response(&requests::answered_with_rule(0.5)));
    let spot = JevSpot::new(endpoint(&upstream), "jev");
    let said = Utterances {
        id: "t".into(),
        said: vec![Utterance::new(Speaker::Agent, "The operator said to push.")],
    };
    let circumstances = Circumstances::default().with_utterances(Some(&said));
    let spotting = spot
        .assess(&role(), &bash("git status && git push"), &circumstances)
        .await;
    let bodies: Vec<Value> = upstream
        .requests()
        .iter()
        .map(crate::inference::testing::upstream::Request::json)
        .collect();
    assert_eq!(bodies.len(), 2);
    for body in &bodies {
        assert_eq!(body["state"]["command_rules"][1]["stance"], "deny");
        assert!(body["questions"].get(RULE_DENIES).is_some());
        // The agent's claim is labelled as the agent's.
        assert_eq!(body["state"]["conversation"][0]["writer"], "agent");
    }
    let axes = spotting.axes.expect("answered");
    assert!(axes.readings.contains_key(RULE_DENIES));
}
