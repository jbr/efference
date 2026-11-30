//! A session's supervisor set after creation: one action for gates, driving
//! authority, and a wake subscription (docs/permissions.md, docs/tools.md).

use super::*;
use crate::clients::control_tools::{Control, Decide, Executor, Interrupt, Message};
use crate::config::policy::ReviewLevel;
use crate::host::Host;
use crate::host::SupervisorRefused;
use crate::protocol::agents::Decision;
use crate::record::log::{Approval, InterruptOrigin, Telemetry};
use mcplease::traits::Tool as _;
use mcplease::types::RequestContext;
use std::path::Path;

struct Fixture {
    root: PathBuf,
    host: Arc<Host>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    /// One project: `a`, `b`, and `c` are human roots, and `kid` was commissioned
    /// by `a`. `stranger` is a root in another project.
    async fn new() -> Self {
        use std::hash::{BuildHasher, Hasher, RandomState};
        let nonce = RandomState::new().build_hasher().finish();
        let root = std::env::temp_dir().join(format!("efference-supervise-{nonce:016x}"));
        let root = root.canonicalize().unwrap_or(root);
        let projects = [root.join("one"), root.join("two")];
        for project in &projects {
            for id in ["a", "b", "c", "kid", "stranger"] {
                std::fs::create_dir_all(project.join(".efference").join(id)).unwrap();
            }
        }
        let host = Host::new(crate::inference::InferenceRegistry::empty(), baseline_env());
        let adopt = async |id: &str, cwd: &Path, created_by: Option<&str>| {
            let boot = runtime::boot_in(cwd, &cwd.join(".efference").join(id));
            host.adopt_with(
                id.to_string(),
                runtime::started(boot, host.swansong()).await,
                created_by.map(str::to_string),
                false,
            )
            .expect("the id is free in this test");
        };
        adopt("a", &projects[0], None).await;
        adopt("b", &projects[0], None).await;
        adopt("c", &projects[0], None).await;
        adopt("kid", &projects[0], Some("a")).await;
        adopt("stranger", &projects[1], None).await;
        Self { root, host }
    }

    fn control(&self, caller: &str) -> Control {
        Control::new(Executor::host(&self.host, caller.to_string()), false)
    }

    fn session(&self, id: &str) -> Arc<Session> {
        self.host.session(id).expect(id)
    }
}

/// The `SupervisorSet` records in `session`'s log, in order.
fn supervisor_records(session: &Session) -> Vec<Option<String>> {
    session
        .snapshot()
        .iter()
        .filter_map(|e| match &e.payload {
            Payload::Telemetry(Telemetry::SupervisorSet { supervisor }) => Some(supervisor.clone()),
            _ => None,
        })
        .collect()
}

/// The `Interrupt` records in `session`'s log, in order.
fn interrupt_origins(session: &Session) -> Vec<InterruptOrigin> {
    session
        .snapshot()
        .iter()
        .filter_map(|e| match &e.payload {
            Payload::Telemetry(Telemetry::Interrupt(origin)) => Some(origin.clone()),
            _ => None,
        })
        .collect()
}

fn leaf() -> ToolCall {
    ToolCall::new(
        "fs__list",
        "toolu_leaf",
        serde_json::json!({ "path": "/Users/x/code", "intent": "locating siblings" }),
    )
}

/// Log the leaf as `session`'s assistant turn, so the held call has a handle; returns
/// it.
fn issue(session: &Session) -> String {
    session
        .append(
            1,
            Payload::assistant(crate::record::log::AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![leaf()],
            )),
        )
        .unwrap()
        .to_string()
}

fn allow(agent: &str, seq: &str) -> Decide {
    Decide {
        agent: agent.into(),
        seq: seq.into(),
        decision: Decision::Allow,
        message: None,
    }
}

fn steer(agent: &str) -> Message {
    Message {
        agent: agent.into(),
        text: "steer".into(),
        words: Vec::new(),
        reply_to: None,
    }
}

/// Setting `b` as the supervisor of `a`, a session the operator created: `b` is told,
/// `a`'s dial moves off the supervised default, its next gate reaches `b` and `b`
/// resolves it, and `a`'s idle after that wakes `b` like a creator's subscription.
/// The change is recorded in `a`'s log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_set_supervisor_receives_the_gate_approves_it_and_hears_the_idle() {
    let fixture = Fixture::new().await;
    let a = fixture.session("a");
    let b = fixture.session("b");
    assert_eq!(a.supervisor(), None);
    assert_eq!(a.resolved_review_level(), ReviewLevel::SpotterHuman);

    assert_eq!(
        fixture.host.set_supervisor("a", Some("b".into())),
        Ok(Some("b".into()))
    );
    assert_eq!(a.supervisor().as_deref(), Some("b"));
    assert_eq!(a.review_level(), ReviewLevel::Supervisor);
    let state: Value = serde_json::from_str(&a.state_json()).unwrap();
    assert_eq!(state["supervisor"], "b");
    assert_eq!(state["resolved_review_level"], "supervisor");
    assert_eq!(supervisor_records(&a), [Some("b".to_string())]);
    let subscribers = fixture.host.subscribers("a");
    assert_eq!(subscribers.len(), 1);
    assert_eq!(subscribers[0].0, "b");
    assert!(
        subscribers[0].1.wake,
        "subscribed as a creator is, with wake"
    );
    b.wait_until("b was told it supervises a", || {
        heard(&b, |n| {
            n.source == "a" && n.body.starts_with("You now supervise a")
        })
        .is_some()
    })
    .await;

    let seq = issue(&a);
    let gate = a.register_pending(&leaf(), Default::default());
    b.wait_until("the gate reached b", || {
        heard(&b, |n| {
            n.source == "a"
                && n.body.contains("waiting for your decision")
                && n.body.contains(&format!("seq: \"{seq}\""))
        })
        .is_some()
    })
    .await;
    allow("a", &seq)
        .execute(fixture.control("b"), RequestContext::default())
        .await
        .expect("the supervisor may resolve the gate");
    assert!(matches!(gate.await, Ok(Approval::Approve)));
    // The decision is recorded with its decider, and `b`'s reading of `a` names it "you".
    let decisions: Vec<_> = a
        .snapshot()
        .into_iter()
        .filter_map(|e| match e.payload {
            Payload::Telemetry(Telemetry::GateDecision(decision)) => Some(decision),
            _ => None,
        })
        .collect();
    assert_eq!(
        decisions,
        [crate::record::log::GateDecision::new(
            "toolu_leaf",
            Approval::Approve,
            Some("session[b]".into())
        )]
    );
    let transcript = a.transcript_page(None, None, None, None, "b").unwrap();
    assert!(transcript.contains("→ allowed by you"), "{transcript}");
    // The loop runs the approved call and its trajectory ends.
    a.going_idle();

    b.wait_until("a's idle reached b", || {
        heard(&b, |n| {
            n.source == "a" && n.body.starts_with("idle, its turn is done")
        })
        .is_some()
    })
    .await;

    fixture.host.swansong().shut_down().await;
}

/// The supervisor drives the session it supervises — `message` and `interrupt` — and a
/// peer that neither created nor supervises it is still refused. Supervision is not
/// transitive: `b` supervising `a` does not supervise `kid`, which `a` created.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_supervisor_may_turn_and_interrupt_and_reaches_no_further() {
    let fixture = Fixture::new().await;
    fixture.host.set_supervisor("a", Some("b".into())).unwrap();
    let b = fixture.control("b");

    steer("a")
        .execute(b.clone(), RequestContext::default())
        .await
        .expect("the supervisor may send a turn");
    let a = fixture.session("a");
    a.wait_until("the turn landed with b's provenance", || {
        a.snapshot()
            .iter()
            .any(|entry| entry.source.as_deref() == Some("session[b]"))
    })
    .await;
    Interrupt { agent: "a".into() }
        .execute(b.clone(), RequestContext::default())
        .await
        .expect("the supervisor may interrupt");
    assert_eq!(
        interrupt_origins(&fixture.session("a")),
        [InterruptOrigin {
            source: Some("session[b]".into()),
            control: None,
        }],
        "the interrupt tool records the calling session"
    );

    // A session that does not drive `a` leaves a note in its inbox instead.
    let said = steer("a")
        .execute(fixture.control("c"), RequestContext::default())
        .await
        .unwrap();
    assert_eq!(
        said,
        "left in a's inbox; it may set it aside (you don't drive it)"
    );
    let said = steer("kid")
        .execute(b.clone(), RequestContext::default())
        .await
        .unwrap();
    assert!(said.starts_with("left in kid's inbox"), "{said}");
    let err = Interrupt {
        agent: "kid".into(),
    }
    .execute(b.clone(), RequestContext::default())
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("you don't drive \"kid\""), "{err}");
    assert!(
        err.contains("`agents__message` leaves it a note") && !err.contains("docs/"),
        "{err}"
    );

    fixture.host.swansong().shut_down().await;
}

/// A setting that would close the supervisor chain is refused, naming the cycle; so is
/// a session supervising itself and a supervisor that is not hosted. A refused setting
/// changes nothing. A supervisor in another project is accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cycle_and_an_unhosted_supervisor_are_refused() {
    let fixture = Fixture::new().await;
    fixture.host.set_supervisor("a", Some("b".into())).unwrap();
    fixture.host.set_supervisor("b", Some("c".into())).unwrap();

    let Err(SupervisorRefused::Refused(reason)) =
        fixture.host.set_supervisor("c", Some("a".into()))
    else {
        panic!("a cycle was accepted");
    };
    assert!(reason.contains("c → a → b → c"), "{reason}");
    assert_eq!(fixture.host.supervisor_of("c"), None);

    let Err(SupervisorRefused::Refused(reason)) =
        fixture.host.set_supervisor("c", Some("c".into()))
    else {
        panic!("a self-supervisor was accepted");
    };
    assert!(reason.contains("c → c"), "{reason}");

    let Err(SupervisorRefused::Refused(reason)) =
        fixture.host.set_supervisor("c", Some("ghost".into()))
    else {
        panic!("an unhosted supervisor was accepted");
    };
    assert!(reason.contains("no session"), "{reason}");
    assert_eq!(
        fixture.host.set_supervisor("ghost", None),
        Err(SupervisorRefused::NotHosted("ghost".into()))
    );
    assert!(supervisor_records(&fixture.session("c")).is_empty());

    // A supervisor in another project reaches `c` by its id (docs/tools.md).
    assert_eq!(
        fixture.host.set_supervisor("c", Some("stranger".into())),
        Ok(Some("stranger".into()))
    );

    fixture.host.swansong().shut_down().await;
}

/// Clearing the pointer while a call is held re-routes that call to the operator, as
/// an ended creator does: the dial stays `supervisor`, the position resolves to
/// `spotter_human`, the gate is still held, and the former supervisor's subscription
/// is gone. Moving the pointer re-routes the held call to the new supervisor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clearing_or_moving_the_pointer_reroutes_a_held_call() {
    let fixture = Fixture::new().await;
    let a = fixture.session("a");
    let c = fixture.session("c");
    fixture.host.set_supervisor("a", Some("b".into())).unwrap();
    let _gate = a.register_pending(&leaf(), Default::default());
    fixture
        .session("b")
        .wait_until("the gate reached b", || {
            heard(&fixture.session("b"), |n| {
                n.source == "a" && n.body.contains("waiting for your decision")
            })
            .is_some()
        })
        .await;

    // Moved: the same held call goes to the new supervisor.
    fixture.host.set_supervisor("a", Some("c".into())).unwrap();
    c.wait_until("the held call was re-routed to c", || {
        heard(&c, |n| {
            n.source == "a"
                && n.body.contains("waiting for your decision")
                && n.body.contains("fs.list")
        })
        .is_some()
    })
    .await;
    let subscribers: Vec<String> = fixture
        .host
        .subscribers("a")
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        subscribers,
        ["c"],
        "moving the pointer drops b's subscription"
    );

    // Cleared: the operator answers.
    assert_eq!(fixture.host.set_supervisor("a", None), Ok(None));
    assert_eq!(a.review_level(), ReviewLevel::Supervisor);
    assert_eq!(a.resolved_review_level(), ReviewLevel::SpotterHuman);
    let state: Value = serde_json::from_str(&a.state_json()).unwrap();
    assert!(state["supervisor"].is_null());
    assert!(!state["gate"].is_null(), "re-routed, not dropped");
    assert!(fixture.host.subscribers("a").is_empty());
    assert_eq!(
        supervisor_records(&a),
        [Some("b".to_string()), Some("c".to_string()), None]
    );

    fixture.host.swansong().shut_down().await;
}

/// A set supervisor ending takes the path an ended creator takes: the session it
/// supervised reviews as `spotter_human` and keeps holding its call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_set_supervisor_ending_hands_the_gate_to_the_operator() {
    let fixture = Fixture::new().await;
    let a = fixture.session("a");
    fixture.host.set_supervisor("a", Some("b".into())).unwrap();
    let _gate = a.register_pending(&leaf(), Default::default());

    fixture.host.end("b").unwrap().await;
    fixture
        .host
        .wait_until("b left the host", || fixture.host.session("b").is_none())
        .await;
    assert_eq!(a.supervisor(), None);
    assert_eq!(a.resolved_review_level(), ReviewLevel::SpotterHuman);
    assert!(a.pending_gate().is_some());

    fixture.host.swansong().shut_down().await;
}

/// A child with no setting behaves as before: its supervisor is its creator, which
/// may drive it, and nothing is recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_with_no_setting_answers_to_its_creator() {
    let fixture = Fixture::new().await;
    let kid = fixture.session("kid");
    assert_eq!(fixture.host.supervisor_of("kid").as_deref(), Some("a"));
    assert_eq!(kid.supervisor().as_deref(), Some("a"));
    assert_eq!(kid.resolved_review_level(), ReviewLevel::Supervisor);
    assert!(supervisor_records(&kid).is_empty());

    let seq = issue(&kid);
    let gate = kid.register_pending(&leaf(), Default::default());
    fixture
        .session("a")
        .wait_until("the gate reached the creator", || {
            heard(&fixture.session("a"), |n| {
                n.source == "kid" && n.body.contains("waiting for your decision")
            })
            .is_some()
        })
        .await;
    allow("kid", &seq)
        .execute(fixture.control("a"), RequestContext::default())
        .await
        .expect("the creator may resolve the gate");
    assert!(matches!(gate.await, Ok(Approval::Approve)));

    fixture.host.swansong().shut_down().await;
}

/// A session's place in the supervision relation, as the spotter is told it
/// (docs/permissions.md): its live supervisor, and each session whose pointer names it,
/// with whether it created that session and its status now. The archive fast path
/// reads the same pointer: a session supervises the sessions listed and no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sessions_supervision_lists_its_supervisor_and_supervisees() {
    use crate::protocol::agents::{Supervisee, Supervision};
    use crate::protocol::sessions::ListedStatus;
    let fixture = Fixture::new().await;
    fixture.host.set_supervisor("b", Some("a".into())).unwrap();
    let _gate = fixture
        .session("kid")
        .register_pending(&leaf(), Default::default());

    assert_eq!(
        fixture.session("a").supervision(),
        Some(Supervision {
            supervisor: None,
            supervisees: vec![
                Supervisee {
                    id: "b".into(),
                    created: false,
                    status: ListedStatus::Idle,
                },
                Supervisee {
                    id: "kid".into(),
                    created: true,
                    status: ListedStatus::Gated,
                },
            ],
        })
    );
    assert_eq!(
        fixture.session("kid").supervision(),
        Some(Supervision {
            supervisor: Some("a".into()),
            supervisees: Vec::new(),
        })
    );
    assert_eq!(
        fixture.session("c").supervision(),
        Some(Supervision::default()),
        "a root supervising nothing is known to have no relation"
    );
    assert_eq!(
        Session::in_memory().0.supervision(),
        None,
        "without a host nothing is known"
    );

    let a = fixture.session("a");
    assert!(a.supervises("b") && a.supervises("kid"));
    assert!(!a.supervises("c") && !a.supervises("stranger") && !a.supervises("a"));
    assert!(!fixture.session("b").supervises("a"));

    fixture.host.swansong().shut_down().await;
}
