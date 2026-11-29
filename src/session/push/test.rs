//! Tests for `push.rs`: the text a push is captioned with. `settle_body` decides
//! what prose a settled turn is announced with, and `gate_body` which line a held
//! gate gets. What the routes do with those captions — validation, status codes,
//! the error envelope — is asserted against a server in the host suite.

/// What [`settle_body`] captions a settled turn with: the tail `Assistant`
/// entry's prose and only that entry's — an earlier turn's text would caption
/// this turn with another one's words.
mod settle_body {
    use crate::record::log::UpstreamFailureRecord;
    use crate::record::log::{ContentBlock, LogEntry, Payload, Timestamp, ToolCall};
    use crate::session::push::settle_body;

    fn entry(seq: u64, payload: Payload) -> LogEntry {
        LogEntry::new(seq, payload).with_at(Timestamp(1000 + seq))
    }

    fn assistant(text: &[&str]) -> Payload {
        Payload::assistant(crate::record::log::AssistantOutput::from_legacy_messages(
            vec![],
            text.iter()
                .map(|t| ContentBlock::Text((*t).to_string()))
                .collect(),
            vec![],
        ))
    }

    #[test]
    fn the_tail_assistant_prose_and_only_it() {
        let entries = vec![
            entry(0, Payload::user("hi")),
            entry(1, assistant(&["an earlier turn"])),
            entry(2, Payload::user("go on")),
            entry(3, assistant(&["two blocks", "join with a space"])),
        ];
        assert_eq!(settle_body(&entries), "two blocks join with a space");
    }

    #[test]
    fn a_failed_tail_is_empty_not_an_earlier_turns_text() {
        let entries = vec![
            entry(0, assistant(&["a finished earlier turn"])),
            entry(
                1,
                Payload::record_only(
                    crate::record::log::AssistantOutput::from_legacy_messages(
                        vec![],
                        vec![ContentBlock::Text("a partial".into())],
                        vec![],
                    ),
                    crate::record::log::Exclusion::Upstream(UpstreamFailureRecord {
                        why: "stream died".into(),
                        stream: None,
                    }),
                ),
            ),
        ];
        assert_eq!(settle_body(&entries), "");
    }

    #[test]
    fn no_prose_is_empty() {
        assert_eq!(settle_body(&[]), "");
        let calls_only = entry(
            0,
            Payload::assistant(crate::record::log::AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![ToolCall::new("bash", "toolu_1", serde_json::json!({}))],
            )),
        );
        assert_eq!(settle_body(&[calls_only]), "");
    }

    #[test]
    fn long_prose_truncates_on_a_char_boundary_with_an_ellipsis() {
        let long = "é".repeat(300);
        let body = settle_body(&[entry(0, assistant(&[&long]))]);
        assert_eq!(body.chars().count(), 201, "200 chars plus the ellipsis");
        assert!(body.ends_with('…'));
        let short = settle_body(&[entry(0, assistant(&["fits"]))]);
        assert_eq!(short, "fits");
    }
}

/// [`gate_body`] uses the call's own `intent` — the purpose — before the
/// spotter's reason — the risk — and falls through the pair to a plain waiting
/// line.
#[test]
fn gate_body_prefers_intent_over_reason() {
    use crate::session::push::gate_body;
    assert_eq!(
        gate_body(
            "write",
            Some("record the decision"),
            Some("outside the tree"),
            None
        ),
        "write — record the decision"
    );
    assert_eq!(
        gate_body("write", None, Some("outside the tree"), None),
        "write — outside the tree"
    );
    assert_eq!(
        gate_body("write", None, None, None),
        "write is waiting for a decision"
    );
}
