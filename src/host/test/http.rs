//! Tests for `http.rs`.

use super::*;

/// `PATCH /loop {review_level}` over the real router + control client (docs/permissions.md):
/// a valid level is set and echoed on `/state`; an unknown level is rejected (400) and the dial
/// is left untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_level_over_the_router() {
    let (log_path, _log_path_dir) = temp_file("review-level.jsonl");

    let (shared, _turns_rx) = Session::from_log(Log::create(&log_path, None).expect("create log"));
    let client = test_client(&shared).await;
    assert_eq!(
        client.review_level("human_only").await.unwrap(),
        "human_only"
    );
    let state: Value = serde_json::from_str(&client.state().await.unwrap()).unwrap();
    assert_eq!(state["review_level"], "human_only");
    // `autonomous` is not mirrored here as a derived bool: it is exactly
    // `review_level == "autonomous"`, which a client can compute, and a state topic
    // carries one value rather than a value plus a restatement of part of it
    // (docs/control-api.md).
    assert!(state.get("autonomous").is_none(), "not restated as a bool");

    // An unknown level is rejected in the typed envelope (docs/control-api.md) and does
    // not move the dial. Asserted through a route rather than on `ErrorBody` directly:
    // what a client depends on is that the *router* answers in one shape, which a test of
    // the type alone would keep passing through a handler that hand-rolled a body.
    let err = client
        .review_level("wat")
        .await
        .expect_err("unknown → error")
        .to_string();
    assert!(err.contains(r#""code":"bad_request""#), "typed code: {err}");
    assert!(err.contains(r#""message":"#), "human half: {err}");
    let state: Value = serde_json::from_str(&client.state().await.unwrap()).unwrap();
    assert_eq!(state["review_level"], "human_only", "unchanged after a 400");
}

/// `POST /turns` submission ids (docs/control-api.md): a client-minted id is
/// adopted and carried on the queued turn, a body
/// without one gets a daemon-minted id, and an oversized one is rejected
/// without enqueueing anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_submission_ids_adopt_or_mint() {
    let (shared, mut turns_rx) = Session::in_memory();
    let client = test_client(&shared).await;

    // Client-minted: adopted verbatim, and on the queued turn.
    client
        .submit(&SubmittedTurn::new("hello", "sub-mine"), None, None)
        .await
        .unwrap()
        .unwrap();
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(queued.readable(), "hello");
    assert_eq!(queued.submission_id, "sub-mine");

    // Absent: daemon-minted, so every submitted turn is identified.
    client.turn("bare").await.unwrap();
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(queued.readable(), "bare");
    assert!(!queued.submission_id.is_empty(), "minted when absent");

    // Oversized: rejected in the typed envelope, nothing enqueued.
    let err = client
        .submit(&SubmittedTurn::new("nope", "x".repeat(129)), None, None)
        .await
        .expect_err("oversized id → 400")
        .to_string();
    assert!(err.contains(r#""code":"bad_request""#), "typed code: {err}");
    assert!(turns_rx.try_recv().is_err(), "rejected turn never queued");
}

/// `POST /turns` adds an optional client-asserted `source` to the queued
/// turn (docs/control-api.md); absent, the turn is the operator's and has
/// none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_source_reaches_the_queued_turn() {
    let (shared, mut turns_rx) = Session::in_memory();
    let client = test_client(&shared).await;

    client
        .turn_with(
            "hi from a script",
            crate::clients::client::TurnOptions {
                source: Some("agent[abc]"),
            },
        )
        .await
        .unwrap();
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(queued.source.as_deref(), Some("agent[abc]"));

    client.turn("from the operator").await.unwrap();
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(queued.source, None);
}

/// `POST /loop/interrupt` records where the interrupt came from
/// (docs/control-api.md): the body's `source` and `control` land on a
/// `Telemetry::Interrupt` entry, an empty body records an origin that names
/// neither, and a body that is not an origin is refused without signalling.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_over_http_records_its_origin() {
    let (shared, _turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;
    let recorded = |shared: &Session| -> Vec<crate::record::log::InterruptOrigin> {
        shared
            .snapshot()
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Telemetry(crate::record::log::Telemetry::Interrupt(origin)) => {
                    Some(origin.clone())
                }
                _ => None,
            })
            .collect()
    };

    app.post("/v1/loop/interrupt")
        .with_body(r#"{"source":"web","control":"stop-button"}"#)
        .await
        .assert_status(200);
    app.post("/v1/loop/interrupt").await.assert_status(200);
    app.post("/v1/loop/interrupt")
        .with_body(r#"{"source":7}"#)
        .await
        .assert_status(400);

    assert_eq!(
        recorded(&shared),
        [
            crate::record::log::InterruptOrigin {
                source: Some("web".into()),
                control: Some("stop-button".into()),
            },
            crate::record::log::InterruptOrigin::default(),
        ]
    );
    let entry = shared
        .snapshot()
        .into_iter()
        .find(|e| {
            matches!(
                &e.payload,
                Payload::Telemetry(crate::record::log::Telemetry::Interrupt(_))
            )
        })
        .unwrap();
    assert_eq!(
        serde_json::to_string(&entry.payload).unwrap(),
        r#"{"Telemetry":{"Interrupt":{"source":"web","control":"stop-button"}}}"#
    );
}

/// The kickoff's source is the harness's alone: the clients leave a turn carrying
/// it out of the transcript, so a client claiming it is refused (docs/context.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kickoff_source_is_reserved() {
    let (shared, mut turns_rx) = Session::in_memory();
    let client = test_client(&shared).await;
    let err = client
        .turn_with(
            "hidden",
            crate::clients::client::TurnOptions {
                source: Some(crate::record::names::sources::KICKOFF_SOURCE),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("reserved"), "{err}");
    let err = client
        .turn_with(
            "hidden",
            crate::clients::client::TurnOptions {
                source: Some("handoff[someone]"),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("hand-off brief"), "{err}");
    assert!(turns_rx.try_recv().is_err(), "rejected turn never queued");
}

/// Recall over the wire (docs/control-api.md): `DELETE /turns/:submission_id` pops the suffix
/// and returns what it actually popped, the `queued` state topic reflects the remainder,
/// and an id the loop already consumed pops nothing rather than erroring.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn withdraw_turns_pops_a_suffix_and_reports_what_it_popped() {
    let (shared, _turns_rx) = Session::in_memory();
    let client = test_client(&shared).await;

    client
        .submit(&SubmittedTurn::new("one", "s1"), None, None)
        .await
        .unwrap()
        .unwrap();
    client
        .submit(&SubmittedTurn::new("two", "s2"), None, None)
        .await
        .unwrap()
        .unwrap();
    client
        .submit(&SubmittedTurn::new("three", "s3"), None, None)
        .await
        .unwrap()
        .unwrap();

    let state = client.state().await.unwrap();
    assert!(
        state.contains(r#""queued":[{"submission_id":"s1","text":"one"}"#),
        "the queue is readable in /state: {state}"
    );

    let popped = client.withdraw_turns("s2").await.unwrap();
    assert_eq!(
        popped.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
        ["two", "three"]
    );
    let state = client.state().await.unwrap();
    assert!(
        state.contains(r#""queued":[{"submission_id":"s1","text":"one"}]"#),
        "the suffix is gone: {state}"
    );

    // The lost race: nothing left under that id — an empty pop, not an error.
    assert!(client.withdraw_turns("s2").await.unwrap().is_empty());
}

/// A `config_edit` decision body decodes into its change, the wire shape the orchestrator
/// posts to upgrade a gate (docs/permissions.md). A `lifetime` from an older
/// client is ignored rather than rejected — every committed change is written to the file now,
/// so there is no lifetime left to choose.
#[test]
fn config_edit_decision_body_decodes() {
    let body = r#"{"decision":"config_edit","lifetime":"persist","note":"in scope",
                       "change":{"command":{"command":"cargo nextest"}}}"#;
    let d: DecisionBody = serde_json::from_str(body).unwrap();
    assert_eq!(d.decision, "config_edit");
    assert_eq!(
        d.change,
        Some(crate::record::log::ConfigChange::Command {
            command: "cargo nextest".into()
        })
    );
}

/// `PUT /approvals/:call_id` treats the id as a precondition (docs/control-api.md):
/// addressing anything but the pending gate is 409 `gate_moved`, whose `detail`
/// contains the *current* gate (`null` = none) so a client re-renders without a
/// second round-trip. The old ambiguous 404 is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn put_approvals_enforces_the_gate_precondition() {
    let (shared, _turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;

    // No gate at all: the precondition fails, and the detail is "none pending".
    let conn = app
        .put("/v1/approvals/toolu_x")
        .with_body(r#"{"decision":"approve"}"#)
        .await;
    conn.assert_status(409);
    let v: Value = serde_json::from_str(conn.body()).unwrap();
    assert_eq!(v["code"], "gate_moved");
    assert!(v["detail"].is_null(), "no gate pending: {v}");

    // A gate for toolu_x: addressing a different id is the moved-gate race, and the
    // body hands back the gate that *is* pending.
    let _rx = shared.register_pending(&bash_call("cargo test"), Default::default());
    let conn = app
        .put("/v1/approvals/toolu_stale")
        .with_body(r#"{"decision":"approve"}"#)
        .await;
    conn.assert_status(409);
    let v: Value = serde_json::from_str(conn.body()).unwrap();
    assert_eq!(
        v["detail"]["call_id"], "toolu_x",
        "the current gate rides as corrective detail: {v}"
    );

    // The precondition holds: the decision applies.
    let conn = app
        .put("/v1/approvals/toolu_x")
        .with_body(r#"{"decision":"approve"}"#)
        .await;
    conn.assert_status(200);
}

/// `GET`/`PATCH /loop` (docs/control-channel.md): one resource for the operator
/// dials, one call can move both — which the two verb-routes it replaced could not —
/// and a part-bad request moves nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loop_resource_moves_both_dials_in_one_call() {
    let (shared, _turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;

    let read: Value = serde_json::from_str(app.get("/v1/loop").await.body()).unwrap();
    assert!(read["pace"]["speed_ms"].is_u64());
    assert_eq!(read["loop_phase"], serde_json::json!({ "phase": "idle" }));
    assert!(
        read.get("running").is_none(),
        "the loop phase replaced the flag"
    );

    let conn = app
        .patch("/v1/loop")
        .with_body(r#"{"pace":{"speed_ms":5000,"held":true},"review_level":"human_only"}"#)
        .await;
    conn.assert_status(200);
    let v: Value = serde_json::from_str(conn.body()).unwrap();
    assert_eq!(v["pace"]["speed_ms"], 5000);
    assert_eq!(v["pace"]["held"], true);
    assert_eq!(v["review_level"], "human_only");

    // Validated whole before anything is applied: a bad review_level rejects the
    // pace change riding beside it.
    app.patch("/v1/loop")
        .with_body(r#"{"pace":{"speed_ms":1},"review_level":"wat"}"#)
        .await
        .assert_status(400);
    let read: Value = serde_json::from_str(app.get("/v1/loop").await.body()).unwrap();
    assert_eq!(read["pace"]["speed_ms"], 5000, "nothing moved on a 400");

    // The resource's fields are its state topics, byte for byte.
    let state: Value = serde_json::from_str(&shared.state_json()).unwrap();
    assert_eq!(state["pace"], read["pace"]);
    assert_eq!(state["review_level"], read["review_level"]);
    assert_eq!(state["loop_phase"], read["loop_phase"]);
}

/// `GET /state?wait=settled` blocks until a decision point — an idle daemon is
/// already settled, so it returns the snapshot at once — and the `wait`
/// grammar rejects a missing or unknown predicate with a 400, never silently
/// returning "now": a client that asked to wait must not be told the present is
/// what it waited for. (The predicate's lifecycle itself is pinned in `pace.rs`
/// at the `Session` level.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_wait_takes_a_predicate() {
    let (shared, _turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;

    let conn = app.get("/v1/state?wait=settled").await;
    conn.assert_status(200);
    let v: Value = serde_json::from_str(conn.body()).unwrap();
    assert!(
        v.get("gate").is_some(),
        "the settled answer is a /state snapshot"
    );

    app.get("/v1/state?wait=now").await.assert_status(400);
    app.get("/v1/state?wait").await.assert_status(400);
    // And an un-waited read still returns immediately.
    app.get("/v1/state").await.assert_status(200);
}

/// A composer attaches by uploading, then naming the upload on the turn
/// (docs/inbox.md): the queued turn carries what the daemon made of the file, a
/// recall hands the attachment back to be staged again, and a name the store
/// does not hold refuses the whole turn rather than landing a message that
/// claims a file that is not there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_carries_the_attachments_it_names() {
    let dir = std::env::temp_dir().join(format!("efference-upload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (shared, mut turns_rx) = Session::in_memory();
    shared.set_attachment_store(crate::session::attachments::Store::new(&dir, "att"));
    let client = test_client(&shared).await;

    let arrival = client
        .upload_attachment("notes one.txt", b"hello\nworld\n".to_vec())
        .await
        .unwrap();
    assert_eq!(arrival.name, "notes one.txt");
    assert_eq!(arrival.path, "att/composer/notes one.txt");
    assert!(
        !dir.join("notes one.txt").exists(),
        "an upload lands in composer/, which the watcher does not read"
    );

    let turn = SubmittedTurn::new("look", "s1").with_attachments(vec![arrival.clone()]);
    client.submit(&turn, None, None).await.unwrap().unwrap();
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(queued.attachment_arrivals(), vec![arrival.clone()]);
    // A submission lands as one document: the prose, then the attachment
    // reference under the minted id (docs/log-and-projection.md). Compared as
    // the wire would carry it — Payload has no PartialEq.
    assert_eq!(
        serde_json::to_value(queued.payload()).unwrap(),
        serde_json::json!({ "User": [ { "Document": {
            "content": [
                { "Text": "look" },
                { "Reference": "r1" }
            ],
            "references": {
                "r1": { "label": "notes one.txt", "target": {
                    "type": "attachment", "name": "notes one.txt",
                    "path": arrival.path, "kind": arrival.kind
                } }
            }
        } } ] })
    );
    let popped = client.withdraw_turns("s1").await.unwrap();
    assert_eq!(popped[0].attachments, vec![arrival.clone()]);

    let err = client
        .submit(
            &SubmittedTurn::new("", "s2").with_attachments(vec![
                crate::record::log::attachment::Arrival {
                    name: "../escape".into(),
                    ..arrival.clone()
                },
            ]),
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("../escape"), "{err}");
    assert!(turns_rx.try_recv().is_err(), "rejected turn never queued");

    client.remove_attachment("notes one.txt").await.unwrap();
    assert!(!dir.join("composer/notes one.txt").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The structured spelling is the whole body (docs/control-api.md): it is
/// `content` with `references`, never alongside `text` or a separate
/// `attachments` list, and never half of itself. Refused before anything
/// queues.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_with_two_spellings_is_refused() {
    let (shared, mut turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;
    for body in [
        serde_json::json!({
            "text": "hello",
            "content": [{ "Text": "hello" }],
            "references": {},
        }),
        serde_json::json!({
            "content": [{ "Text": "look" }],
            "references": {},
            "attachments": [{ "name": "n.txt", "path": "att/composer/n.txt",
                              "kind": { "Binary": { "bytes": 1 } } }],
        }),
        serde_json::json!({ "content": [{ "Text": "hello" }] }),
        serde_json::json!({ "references": {} }),
        serde_json::json!({}),
    ] {
        app.post("/v1/turns")
            .with_body(body.to_string())
            .await
            .assert_status(400);
    }
    assert!(turns_rx.try_recv().is_err(), "nothing was queued");
}

/// Every structured definition is validated against the session and the host
/// before it queues: an occurrence needs a definition, a definition needs an
/// occurrence, ids stay in the readable charset, and a filesystem target is
/// checked for form — absolute, in normal form, present, of the claimed kind —
/// though it grants nothing here (docs/control-api.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_structured_turn_validates_its_references_before_queueing() {
    let dir = crate::platform::testing::temp_dir("refs");
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, "notes\n").unwrap();
    let missing = dir.path().join("missing.md");
    let (shared, mut turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;
    let agent = serde_json::json!({
        "label": "reviewer",
        "target": { "type": "agent", "session": "castback" }
    });
    let filesystem = |path: String, kind: &str, read: bool, write: bool| {
        serde_json::json!({
            "label": "notes",
            "target": { "type": "filesystem", "original": "notes.md",
                        "path": path, "target": kind,
                        "access": { "read": read, "write": write } }
        })
    };
    let attachment = serde_json::json!({
        "label": "n.txt",
        "target": { "type": "attachment", "name": "n.txt" }
    });
    let cases = [
        // Used but not defined.
        serde_json::json!({ "content": [{ "Reference": "a" }], "references": {} }),
        // Defined but never used.
        serde_json::json!({ "content": [{ "Text": "hi" }], "references": { "a": agent } }),
        // An id that would not read inline.
        serde_json::json!({
            "content": [{ "Reference": "a b" }],
            "references": { "a b": agent },
        }),
        // A filesystem target is absolute…
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": filesystem("notes.md".into(), "file", true, false) },
        }),
        // …in normal form (a `..` spelling names something the policy would not)…
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": filesystem(
                dir.path().join("..").join("notes.md").display().to_string(),
                "file", true, false,
            ) },
        }),
        // …present…
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": filesystem(missing.display().to_string(), "file", true, false) },
        }),
        // …and of the kind it claims.
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": filesystem(notes.display().to_string(), "directory", true, false) },
        }),
        // Asking for neither read nor write is not a reference.
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": filesystem(notes.display().to_string(), "file", false, false) },
        }),
        // An attachment the store does not hold.
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": attachment },
        }),
        // An agent the host does not know, through a session-only route.
        serde_json::json!({
            "content": [{ "Reference": "a" }],
            "references": { "a": agent },
        }),
    ];
    for body in cases {
        app.post("/v1/turns")
            .with_body(body.to_string())
            .await
            .assert_status(400);
    }
    assert!(turns_rx.try_recv().is_err(), "nothing was queued");
}

/// A filesystem reference that passes the form checks is accepted and queues
/// with its definition intact — the asserted access is recorded, while what it
/// authorizes is decided at admission (docs/control-api.md,
/// docs/permissions.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filesystem_reference_queues_with_its_definition() {
    let dir = crate::platform::testing::temp_dir("refs-queued");
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, "notes\n").unwrap();
    let (shared, mut turns_rx) = Session::in_memory();
    let app = test_server(&shared).await;
    let body = serde_json::json!({
        "content": [{ "Text": "look" }, { "Reference": "r1" }],
        "references": { "r1": {
            "label": "notes",
            "target": { "type": "filesystem", "original": "notes.md",
                        "path": notes.display().to_string(), "target": "file",
                        "access": { "read": true, "write": true } }
        } },
    });
    app.post("/v1/turns")
        .with_body(body.to_string())
        .await
        .assert_status(202);
    let queued = turns_rx.recv().await.unwrap();
    assert_eq!(
        serde_json::to_value(queued.payload()).unwrap(),
        serde_json::json!({ "User": [ { "Document": {
            "content": [ { "Text": "look" }, { "Reference": "r1" } ],
            "references": { "r1": { "label": "notes", "target": {
                "type": "filesystem", "original": "notes.md",
                "path": notes.display().to_string(), "target": "file",
                "access": { "read": true, "write": true }
            } } },
        } } ] })
    );
}
