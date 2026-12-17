//! The reopen notice an operator transcript shows for a `Resumed` entry
//! (docs/resumption.md): what it says of where the session stopped.

use crate::record::log::{CallId, Resumed, StoppedAt};
use crate::record::project::render_resumed;

fn pending(resumed: Resumed) -> Resumed {
    resumed.with_pending_calls(vec![CallId("a".into())])
}

/// A reopening that set nothing aside is the opening sentence alone.
#[test]
fn a_plain_resume_says_only_how_long_it_sat() {
    assert_eq!(
        render_resumed(&Resumed::new(480_000), 9),
        "⟢ session resumed after 8m."
    );
}

/// Each stop point has its own sentence.
#[test]
fn the_notice_says_where_the_session_stopped() {
    let said = |stopped_at: StoppedAt| {
        render_resumed(
            &pending(Resumed::new(480_000)).with_stopped_at(Some(stopped_at)),
            9,
        )
    };
    assert_eq!(
        said(StoppedAt::Question {
            call_id: CallId("a".into())
        }),
        "⟢ session resumed after 8m. Its question is open again."
    );
    assert_eq!(
        said(StoppedAt::Gate {
            call_id: CallId("a".into()),
            call: "bash `rm -r build`".into()
        }),
        "⟢ session resumed after 8m. The held call is waiting for a decision again."
    );
    assert_eq!(
        said(StoppedAt::Call {
            call_id: CallId("a".into()),
            call: "bash `echo hello`".into()
        }),
        "⟢ session resumed after 8m. It stopped before running bash `echo hello`; nothing \
         runs until it is continued or sent a message."
    );
    assert_eq!(
        said(StoppedAt::Results { count: 1 }),
        "⟢ session resumed after 8m. It stopped with 1 result awaiting triage; nothing runs \
         until it is continued or sent a message."
    );
    assert_eq!(
        said(StoppedAt::Results { count: 2 }),
        "⟢ session resumed after 8m. It stopped with 2 results awaiting triage; nothing runs \
         until it is continued or sent a message."
    );
}

/// An entry with pending calls and no stop point, written before the field existed,
/// keeps the generic sentence, and reads back from its JSON.
#[test]
fn an_entry_without_a_stop_point_keeps_the_generic_sentence() {
    let old = r#"{"gap_ms":480000,"pending_calls":["a","b"]}"#;
    let resumed: Resumed = serde_json::from_str(old).unwrap();
    assert_eq!(resumed.stopped_at, None);
    assert_eq!(
        render_resumed(&resumed, 9),
        "⟢ session resumed after 8m. The session stopped with 2 tool calls pending; nothing \
         runs until the operator acts."
    );
    assert_eq!(
        serde_json::to_string(&resumed).unwrap(),
        old,
        "an absent stop point stays absent"
    );
}

/// The stop point is stored as a tagged object and reads back.
#[test]
fn a_stop_point_round_trips() {
    let resumed = pending(Resumed::new(1)).with_stopped_at(Some(StoppedAt::Call {
        call_id: CallId("a".into()),
        call: "bash `ls`".into(),
    }));
    let json = serde_json::to_string(&resumed).unwrap();
    assert!(
        json.contains(r#""stopped_at":{"kind":"call","call_id":"a","call":"bash `ls`"}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Resumed>(&json).unwrap(), resumed);
}
