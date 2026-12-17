//! Where a pending batch stood when the host stopped, derived from the log
//! (`recovery::stopped_at`, docs/resumption.md).

use super::*;
use crate::record::log::{Spot, Stance, StoppedAt};
use crate::record::recovery::stopped_at;

fn label(call: &ToolCall) -> String {
    format!("<{}>", call.name)
}

fn derived(log: &[LogEntry]) -> Option<StoppedAt> {
    stopped_at(log, &resume_point(log).unwrap(), label)
}

fn ask(id: &str) -> ToolCall {
    ToolCall::new(
        crate::record::names::tools::ASK,
        id,
        serde_json::json!({"question": "which?"}),
    )
}

fn assistant_with(calls: Vec<ToolCall>) -> Payload {
    Payload::assistant(AssistantOutput::from_legacy_messages(vec![], vec![], calls))
}

fn spot(id: &str, stance: Stance) -> Payload {
    Payload::Spot(Spot::new(id, stance, "reason"))
}

fn id(id: &str) -> CallId {
    CallId(id.into())
}

/// A log that ends cleanly has no stop point, and neither has one that rolled back past
/// its batch.
#[test]
fn a_log_that_ends_cleanly_stopped_nowhere() {
    let clean = vec![
        user(0),
        at(1, calls_assistant(&["a"])),
        at(2, result("a", WireState::Raw)),
    ];
    assert_eq!(derived(&clean), None);
    let mut crashed = clean.clone();
    crashed.push(at(3, calls_assistant(&["b"])));
    crashed.push(at(4, started("b")));
    assert_eq!(derived(&crashed), None);
}

/// The first never-started call decides the kind; a call with no judgement is a call to run.
#[test]
fn a_call_that_never_ran_is_named() {
    let log = vec![user(0), at(1, calls_assistant(&["a", "b"]))];
    assert_eq!(
        derived(&log),
        Some(StoppedAt::Call {
            call_id: id("a"),
            call: "<bash>".into()
        })
    );
    // A spotter that cleared it leaves it a call to run.
    let mut cleared = log.clone();
    cleared.push(at(2, spot("a", Stance::Clear)));
    assert_eq!(
        derived(&cleared),
        Some(StoppedAt::Call {
            call_id: id("a"),
            call: "<bash>".into()
        })
    );
}

/// A call whose latest `Spot` is `gate` or `watch` is held at the gate.
#[test]
fn a_judged_call_is_a_gate() {
    for stance in [Stance::Gate, Stance::Watch] {
        let log = vec![
            user(0),
            at(1, calls_assistant(&["a"])),
            at(2, spot("a", stance)),
        ];
        assert_eq!(
            derived(&log),
            Some(StoppedAt::Gate {
                call_id: id("a"),
                call: "<bash>".into()
            }),
            "{stance:?}"
        );
    }
    // The latest judgement counts.
    let log = vec![
        user(0),
        at(1, calls_assistant(&["a"])),
        at(2, spot("a", Stance::Gate)),
        at(3, spot("a", Stance::Clear)),
    ];
    assert!(matches!(derived(&log), Some(StoppedAt::Call { .. })));
}

/// An unanswered `ask` is a question.
#[test]
fn an_unanswered_ask_is_a_question() {
    let log = vec![user(0), at(1, assistant_with(vec![ask("q")]))];
    assert_eq!(
        derived(&log),
        Some(StoppedAt::Question { call_id: id("q") })
    );
}

/// A call that never started comes before a captured result in the report, whatever their
/// order: a batch with a captured result and an `ask` after it reports the question.
#[test]
fn a_captured_result_does_not_hide_a_never_started_call() {
    let bash = ToolCall::new("bash", "a", serde_json::json!({"command": "ls"}));
    let log = vec![
        user(0),
        at(1, assistant_with(vec![bash, ask("q")])),
        at(2, started("a")),
        at(3, result("a", WireState::Pending)),
    ];
    assert_eq!(
        derived(&log),
        Some(StoppedAt::Question { call_id: id("q") })
    );
}

/// With every call started and no verdict on the results, the report counts them.
#[test]
fn captured_results_alone_are_counted() {
    let log = vec![
        user(0),
        at(1, calls_assistant(&["a", "b", "c"])),
        at(2, started("a")),
        at(3, result("a", WireState::Pending)),
        at(4, started("b")),
        at(5, result("b", WireState::Pending)),
        at(6, started("c")),
        at(7, result("c", WireState::Raw)),
    ];
    assert_eq!(derived(&log), Some(StoppedAt::Results { count: 2 }));
}

/// The loader writes the stop point into the entry, labelled as a gate's status line
/// labels a call.
#[tokio::test]
async fn the_loader_records_the_call_it_stopped_before() {
    let root = Root::new("resume-stopped");
    left_behind(&root, "stopped", |log| {
        log.append(1, Payload::user("go")).unwrap();
        log.append(1, call_assistant("call_5")).unwrap();
    })
    .await;
    let registry = codex_registry(root.path(), "stopped");
    let (boot, _) = resume(resume_request(&root, "stopped", &registry))
        .await
        .expect("a pending batch resumes");
    let Payload::Resumed(resumed) = &boot.log.entries().last().unwrap().payload else {
        panic!("the Resumed entry is last");
    };
    assert_eq!(
        resumed.stopped_at,
        Some(StoppedAt::Call {
            call_id: id("call_5"),
            call: "bash `ls`".into()
        })
    );
    drop_boot(boot);
}
