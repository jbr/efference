//! A question open when the host stopped (docs/resumption.md): open again as soon as the
//! session resumes, answered by one turn, numbered as before the stop, and not announced
//! a second time.

use super::*;
use crate::record::project::{ApiBlock, Role};

/// **The reported case.** A session that stopped with a question unanswered has it open
/// again as soon as it resumes, with no wake and no request. One submitted turn answers
/// it: the turn lands as the question's result, nothing is held back or delivered after
/// it, and the next request reads the answer in the question's place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_question_is_open_at_once_and_one_turn_answers_it() {
    let log = stopped_log(vec![question("a1", "Which branch?")], &["a1"], |_| {});
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, log, |_| {});
    let session = Arc::clone(runtime.session());

    session
        .wait_until("the question is open", || session.asking().is_some())
        .await;
    assert_eq!(session.loop_phase(), LoopPhase::Asking);
    assert_eq!(upstream.count(), 0, "nothing was sent to open it");

    session.submit_client_turn(SubmittedTurn::new("main", "s1"));
    finished(&session, &upstream, 1).await;
    host.shut_down().await;

    let log = session.snapshot();
    let answer = results_of(&log, "a1");
    let [answer] = answer.as_slice() else {
        panic!("one result for the question: {answer:?}");
    };
    let Payload::ToolResult { raw, .. } = &answer.payload else {
        unreachable!("a result entry");
    };
    assert_eq!(raw.content, "main");
    assert_eq!(answer.submission_id.as_deref(), Some("s1"));
    assert!(
        !log.iter().any(|e| says(e, "main")),
        "no user turn carries the answer"
    );
    assert_eq!(upstream.count(), 1, "one request, after the answer");

    let messages = session.project_messages();
    let answered = messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .unwrap();
    match &answered.content[..] {
        [ApiBlock::ToolResult { .. }] => {}
        other => panic!("the answer is the question's result alone: {other:?}"),
    }
    assert!(serde_json::to_string(answered).unwrap().contains("main"));
}

/// **A question keeps its number and is not announced again.** The second of three
/// questions was open at the stop: it is question 2 of 3 again, with no push moment. The
/// third was never put, so it is announced when it opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopened_question_keeps_its_number_and_is_not_announced_again() {
    let log = stopped_log(
        vec![
            question("a1", "First?"),
            question("a2", "Second?"),
            question("a3", "Third?"),
        ],
        &["a2", "a3"],
        |log| answered(log, "a1", "yes"),
    );
    let upstream = ScriptedUpstream::new(|_| Canned::stream(end_turn()));
    let (host, runtime, _dir) = launch(&upstream, log, |_| {});
    let session = Arc::clone(runtime.session());

    session
        .wait_until("the second question is open", || session.asking().is_some())
        .await;
    let open = session.asking().unwrap();
    assert_eq!(
        (open.call_id.as_str(), open.n, open.of),
        ("a2", 2, 3),
        "numbered against the whole completion"
    );
    assert!(
        moments(&session.snapshot(), MomentKind::Ask).is_empty(),
        "a reopened question makes no moment"
    );

    session.submit_client_turn(SubmittedTurn::new("two", "s2"));
    session
        .wait_until("the third question is open and announced", || {
            // The question is readable before its moment is in the log, so wait for both.
            session.asking().is_some_and(|ask| ask.call_id == "a3")
                && !moments(&session.snapshot(), MomentKind::Ask).is_empty()
        })
        .await;
    let open = session.asking().unwrap();
    assert_eq!((open.n, open.of), (3, 3));
    assert_eq!(
        moments(&session.snapshot(), MomentKind::Ask).len(),
        1,
        "a question first put after the restart is announced"
    );

    session.submit_client_turn(SubmittedTurn::new("three", "s3"));
    finished(&session, &upstream, 1).await;
    host.shut_down().await;
}
