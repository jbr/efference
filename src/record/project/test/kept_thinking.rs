//! The thinking of turns a summary keeps, left out of the projection
//! (docs/log-and-projection.md, *Thinking in the turns a summary keeps*).

use super::*;
use crate::record::log::{
    Audience, Exclusion, LoggedInference, MessagesOutputBlock as Block, Provider, RequestOrigin,
    RequestStage, RequestStageKind, ResponsesOutputItem, Resumed,
};

fn preamble(model: &str) -> Payload {
    let main = LoggedInference::new("anthropic", Provider::Anthropic, model);
    Payload::preamble("You are m.", " …", Default::default(), Some(main))
}

fn thinking(name: &str) -> Block {
    Block::Thinking {
        text: name.into(),
        signature: format!("sig-{name}"),
    }
}

/// A turn that thought `name` and said `name`.
fn thought(name: &str) -> Payload {
    Payload::assistant(AssistantOutput::Messages(vec![
        thinking(name),
        Block::Text(format!("said {name}")),
    ]))
}

fn sent() -> Payload {
    let stage = RequestStage::new(1, RequestOrigin::Turn, RequestStageKind::Sent);
    Payload::Telemetry(Telemetry::RequestStage(stage))
}

/// `payloads` as a log on Claude, the preamble at seq 0 and the rest from 1.
fn log_of(payloads: Vec<Payload>) -> Vec<LogEntry> {
    on("claude-opus-5-6", payloads)
}

fn on(model: &str, payloads: Vec<Payload>) -> Vec<LogEntry> {
    std::iter::once(preamble(model))
        .chain(payloads)
        .enumerate()
        .map(|(seq, payload)| entry(seq as u64, 1, payload))
        .collect()
}

/// The thinking on the wire, in order.
fn thoughts(log: &[LogEntry]) -> Vec<String> {
    project_semantic(log)
        .iter()
        .filter_map(|turn| match turn {
            WireTurn::Assistant(output) => Some(output.reasoning_text().join("")),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect()
}

fn summary(from: Seq, upto: Seq) -> Payload {
    Payload::Summary(Summary::consolidation(from, upto, "account"))
}

/// Before the range, inside it, after it, and after the summary: only the kept turn's
/// blocks go, its prose stays, and the bytes ahead of the range are the ones already
/// cached.
#[test]
fn only_the_kept_turns_lose_their_thinking() {
    let before = vec![
        Payload::user("a"),
        thought("head"),
        Payload::user("b"),
        thought("replaced"),
        Payload::user("c"),
        thought("kept"),
    ];
    let unsummarized = log_of(before.clone());
    let mut after = before;
    after.extend([summary(3, 4), Payload::user("d"), thought("later")]);
    let log = log_of(after);
    assert_eq!(thoughts(&unsummarized), ["head", "replaced", "kept"]);
    assert_eq!(thoughts(&log), ["head", "later"]);
    let turns = project_semantic(&log);
    assert!(
        turns.contains(&WireTurn::Assistant(AssistantOutput::Messages(vec![
            Block::Text("said kept".into())
        ])))
    );
    assert_eq!(turns[..2], project_semantic(&unsummarized)[..2]);
}

/// A response in flight when a detached consolidation is adopted is recorded after the
/// summary and was minted against the text before it, so it loses its thinking too. The
/// next request is built from the summary, and its response keeps its own.
#[test]
fn a_response_in_flight_at_the_summary_loses_its_thinking() {
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        sent(),
        summary(1, 2),
        thought("in flight"),
        Payload::user("c"),
        sent(),
        thought("fresh"),
    ]);
    assert_eq!(thoughts(&log), ["fresh"]);
}

/// Each attempt of a retry schedule has a stage of its own and may leave a record-only
/// turn, and all of them send the turns projected before the first. A summary adopted
/// between two of them is in none.
#[test]
fn an_answer_to_a_retry_was_minted_before_the_first_attempt() {
    let failed = Payload::Assistant {
        output: AssistantOutput::Messages(vec![thinking("failed")]),
        excluded: Some(Exclusion::Empty),
    };
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        sent(),
        summary(1, 2),
        failed,
        sent(),
        thought("retried"),
        Payload::user("c"),
        sent(),
        thought("fresh"),
    ]);
    assert_eq!(thoughts(&log), ["fresh"]);
}

/// Within a tool loop, a summary recorded before the result a request answers was in
/// that request, so the answer keeps its thinking.
#[test]
fn an_answer_to_a_result_after_the_summary_keeps_its_thinking() {
    let call = ToolCall::new("bash", "t1", json!({}));
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        Payload::assistant(AssistantOutput::Messages(vec![
            thinking("calling"),
            Block::ToolUse(call),
        ])),
        summary(1, 2),
        Payload::tool_result("t1", RawResult::text("done"), WireState::Raw),
        sent(),
        thought("answering"),
    ]);
    assert_eq!(thoughts(&log), ["answering"]);
}

/// An agent-called `consolidate`: the calling turn precedes the summary. Its call and
/// the result stay paired; its thinking, redacted blocks included, goes.
#[test]
fn the_turn_that_called_consolidate_keeps_its_call() {
    let call = ToolCall::new("consolidate", "c1", json!({"from": 1}));
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        sent(),
        Payload::assistant(AssistantOutput::Messages(vec![
            thinking("calling"),
            Block::RedactedThinking {
                data: "opaque".into(),
            },
            Block::ToolUse(call.clone()),
        ])),
        summary(1, 2),
        Payload::tool_result("c1", RawResult::text("done"), WireState::Raw),
    ]);
    let turns = project_semantic(&log);
    let at = turns.len() - 2;
    assert_eq!(
        turns[at],
        WireTurn::Assistant(AssistantOutput::Messages(vec![Block::ToolUse(call)]))
    );
    assert!(matches!(&turns[at + 1], WireTurn::User(parts)
        if matches!(parts[..], [UserPart::ToolResult { .. }])));
}

/// A kept turn that only thought has nothing left to send. It is skipped, and the user
/// turns on either side of it are one turn, so the roles still alternate.
#[test]
fn a_kept_turn_that_only_thought_is_skipped() {
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        Payload::assistant(AssistantOutput::Messages(vec![
            thinking("only"),
            Block::Text("\n".into()),
        ])),
        Payload::user("c"),
        summary(1, 2),
    ]);
    let turns = project_semantic(&log);
    assert_eq!(
        turns[1..],
        [WireTurn::User(vec![
            UserPart::Text("b".into()),
            UserPart::Text("c".into()),
        ])]
    );
}

/// A compaction replaces the log from its start, so every turn of the tail it keeps loses
/// its thinking.
#[test]
fn a_compaction_tail_loses_its_thinking() {
    let main = LoggedInference::new("anthropic", Provider::Anthropic, "claude-opus-5-6");
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        thought("tail one"),
        Payload::user("c"),
        thought("tail two"),
        Payload::Summary(Summary::compaction(2, "digest", main)),
        Payload::user("d"),
        thought("later"),
    ]);
    assert_eq!(thoughts(&log), ["later"]);
}

/// A second summary leaves out what was minted between the first and itself, and what the
/// first left out stays out.
#[test]
fn a_later_summary_leaves_out_what_came_before_it() {
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        thought("kept by both"),
        summary(1, 2),
        Payload::user("c"),
        thought("replaced later"),
        Payload::user("d"),
        thought("kept by the second"),
        summary(6, 7),
        Payload::user("e"),
        thought("later"),
    ]);
    assert_eq!(thoughts(&log), ["later"]);
}

/// A summary this reader does not see, or one a resume rolled back, changes nothing.
#[test]
fn a_summary_that_does_not_apply_leaves_thinking_in_place() {
    let turns = [
        Payload::user("a"),
        thought("first"),
        Payload::user("b"),
        thought("second"),
    ];
    let mut for_triage = Summary::consolidation(1, 2, "account");
    for_triage.audience = Audience::Triage;
    let mut other_reader = turns.to_vec();
    other_reader.push(Payload::Summary(for_triage));
    assert_eq!(thoughts(&log_of(other_reader)), ["first", "second"]);

    let mut rolled_back = turns.to_vec();
    let mut resumed = Resumed::new(1);
    resumed.resumes_after = Some(4);
    rolled_back.extend([summary(1, 2), Payload::Resumed(resumed)]);
    assert_eq!(thoughts(&log_of(rolled_back)), ["first", "second"]);
}

/// The binding is Claude's. A Gemini model on the Messages skin refuses a replayed call
/// whose thought signature is missing (docs/transport.md), and a log that records no
/// model projects as it always has.
#[test]
fn another_models_thinking_stays() {
    let payloads = || {
        vec![
            Payload::user("a"),
            thought("replaced"),
            Payload::user("b"),
            thought("kept"),
            summary(1, 2),
        ]
    };
    assert_eq!(thoughts(&on("google/gemini-3-pro", payloads())), ["kept"]);
    assert_eq!(thoughts(&log_of(payloads())), Vec::<String>::new());
    let unrecorded = &log_of(payloads())[1..];
    assert_eq!(thoughts(unrecorded), ["kept"]);
}

/// The other dialects' reasoning is replayed as recorded, whatever the model's name.
#[test]
fn another_dialects_reasoning_stays() {
    let kept = AssistantOutput::Responses(vec![ResponsesOutputItem::Reasoning {
        id: "r1".into(),
        status: None,
        summary: vec![],
        content: vec![],
        encrypted_content: Some("sealed".into()),
    }]);
    let log = log_of(vec![
        Payload::user("a"),
        thought("replaced"),
        Payload::user("b"),
        Payload::assistant(kept.clone()),
        summary(1, 2),
    ]);
    assert_eq!(
        project_semantic(&log).last(),
        Some(&WireTurn::Assistant(kept))
    );
}

/// The kept answer that only thought is not on the wire, and the conversation still ends
/// where it would with an answer that is: on the model's word when a summary replaced what
/// came before the answer, and on the summary, a user turn the model has not answered,
/// when it replaced the answer itself or something after it.
#[test]
fn a_skipped_answer_ends_the_conversation_as_a_sent_one_does() {
    let only = || Payload::assistant(AssistantOutput::Messages(vec![thinking("only")]));
    let main = LoggedInference::new("anthropic", Provider::Anthropic, "claude-opus-5-6");
    let compaction = |upto| Payload::Summary(Summary::compaction(upto, "digest", main.clone()));
    let failed = || Payload::Assistant {
        output: AssistantOutput::Messages(vec![thinking("failed")]),
        excluded: Some(Exclusion::Empty),
    };
    // Seqs: user 1, assistant 2, user 3, answer 4, a record-only turn 5, summary 6.
    for (summary, on_the_answer) in [
        (summary(1, 2), true),
        (compaction(2), true),
        (compaction(3), true),
        (summary(3, 4), false),
        (compaction(4), false),
        (summary(5, 5), false),
    ] {
        for answer in [only(), thought("answer")] {
            let log = log_of(vec![
                Payload::user("a"),
                thought("first"),
                Payload::user("b"),
                answer,
                failed(),
                summary.clone(),
            ]);
            let tail = conversation_tail(&log);
            assert_eq!(
                matches!(tail, ConversationTail::Assistant(_)),
                on_the_answer,
                "{summary:?}: {tail:?}"
            );
            assert_ne!(tail, ConversationTail::Empty);
        }
    }
}
