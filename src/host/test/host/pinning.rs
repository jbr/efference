//! Preview pins at the host boundary (docs/control-api.md): a creation that
//! carries the choices a preview displayed starts on them even when the
//! learned rankings moved, without turning them into explicit picks; an
//! explicit edit still wins, and a pin that no longer validates fails before a
//! session is minted.

use super::observations::{
    assert_complete_row, caller_env, learnable_registry, record_launch_models, recorded_creation,
    scope, started_state, state_db,
};
use super::*;
use crate::config::env::Lineage;
use crate::config::history::{History, Scope, now};
use crate::config::observations::{ObservationTriage, Observations};
use crate::inference::{ModelPin, PreviewPins, TriageChoice, TriagePin};
use std::path::Path;

/// The legacy explicit-pick rows. Opening through the store first creates both
/// tables even when nothing has written to them, so a zero is a real zero.
fn legacy_pick_counts(db: &Path, scope: &Scope) -> (i64, i64) {
    let _ = History::at(db.to_path_buf()).default(scope, now());
    let connection = rusqlite::Connection::open(db).expect("the state database opens");
    let count = |table: &str| {
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap_or_else(|error| panic!("{table}: {error}"))
    };
    (count("model_picks"), count("triage_picks"))
}

async fn preview(server: &TestServer<impl trillium::Handler>, cwd: &Path) -> Value {
    let response = server
        .build(trillium::Method::Query, "/sessions")
        .with_json_body(&serde_json::json!({"cwd": cwd}))
        .await;
    response.assert_status(200);
    json(response.body())
}

/// A creation pinned to an earlier preview launches the shown choices after a
/// later launch changes the learned default. Its row records what ran, and the
/// pin is not recorded as a legacy pick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_creation_pinned_to_the_preview_launches_what_was_shown() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let scope = scope(&one);
    let store = Observations::at(db.clone());
    record_launch_models(
        &store,
        &scope,
        "gpt-5.6",
        "gpt-5.6-terra",
        ObservationTriage::Shared,
    );
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    let first = preview(&server, &one).await;
    assert_eq!(first["effective"]["main"]["value"]["model"], "gpt-5.6");
    assert_eq!(
        first["effective"]["spotter"]["value"]["model"],
        "gpt-5.6-terra"
    );
    assert_eq!(first["effective"]["triage"]["value"]["mode"], "shared");

    // Launching three more sessions under the same scope outweighs the seed,
    // so an unpinned preview now resolves the newer models and a separate
    // triage.
    for _ in 0..3 {
        record_launch_models(
            &store,
            &scope,
            "gpt-5.5",
            "gpt-5.5-terra",
            ObservationTriage::Separate {
                connection: "brain".to_string(),
                model: "gpt-5.5-terra".to_string(),
            },
        );
    }
    let moved = preview(&server, &one).await;
    assert_eq!(
        moved["effective"]["main"]["value"]["model"], "gpt-5.5",
        "the learned default changed after the first preview"
    );
    assert_eq!(
        moved["effective"]["spotter"]["value"]["model"], "gpt-5.5-terra",
        "the learned spotter moved with the newer launches too"
    );
    assert_eq!(moved["effective"]["triage"]["value"]["mode"], "separate");

    // The creation sends back the first preview's choices.
    let created = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": one.clone(),
            "env": caller_env(&roots),
            "pins": {
                "main": {"connection": "brain", "model": "gpt-5.6"},
                "spotter": {"connection": "brain", "model": "gpt-5.6-terra"},
                "triage": {"mode": "shared"},
            },
        }))
        .await;
    created.assert_status(201);
    let id = json(created.body())["id"]
        .as_str()
        .expect("the creation answers its id")
        .to_string();
    let state = recorded_creation(&host, &server, &id, 5).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    let inference = &state["session_identity"]["inference"];
    assert_eq!(inference["main"]["model"], "gpt-5.6");
    assert_eq!(inference["spotter"]["model"], "gpt-5.6-terra");
    assert_eq!(inference["triage"]["shared"], true);

    let rows = host.observations.all();
    assert_eq!(rows.len(), 5, "the seed, three launches, and this creation");
    assert_complete_row(
        &rows[4],
        &scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );
    host.swansong().shut_down().await;
}

/// An explicit main edit and an explicit Shared win over the pins for their
/// roles, while the untouched spotter keeps its pin. The explicit main is a
/// legacy pick; the pin is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_edits_win_over_pins_role_by_role() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let scope = scope(&one);
    record_launch_models(
        &Observations::at(db.clone()),
        &scope,
        "gpt-5.6",
        "gpt-5.6-terra",
        ObservationTriage::Separate {
            connection: "brain".to_string(),
            model: "gpt-5.6-terra".to_string(),
        },
    );
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    let created = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": one.clone(),
            "env": caller_env(&roots),
            "connection": "brain",
            "model": "gpt-5.5",
            "triage": {"mode": "shared"},
            "pins": {
                "main": {"connection": "brain", "model": "gpt-5.6"},
                "spotter": {"connection": "brain", "model": "gpt-5.6-terra"},
                "triage": {
                    "mode": "separate",
                    "connection": "brain",
                    "model": "gpt-5.6-terra",
                },
            },
        }))
        .await;
    created.assert_status(201);
    let id = json(created.body())["id"]
        .as_str()
        .expect("the creation answers its id")
        .to_string();
    let state = recorded_creation(&host, &server, &id, 2).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    let inference = &state["session_identity"]["inference"];
    assert_eq!(inference["main"]["model"], "gpt-5.5", "the edit won");
    assert_eq!(
        inference["spotter"]["model"], "gpt-5.6-terra",
        "the untouched spotter kept its pin"
    );
    assert_eq!(
        inference["triage"]["shared"], true,
        "the explicit Shared won over the separate pin"
    );

    let rows = host.observations.all();
    assert_eq!(rows.len(), 2, "the seed plus this creation");
    assert_complete_row(
        &rows[1],
        &scope,
        ("brain", "gpt-5.5"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );
    host.swansong().shut_down().await;
}

/// Pins resolve for their roles without being recorded as explicit picks, while
/// an explicit main still is. Asserted after a direct creation's
/// `Starting::finished`, which the host reaches only after the legacy pick
/// writes; the observation row it records earlier is not such a boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pinned_roles_are_not_legacy_picks_but_an_explicit_main_is() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let scope = scope(&one);
    let host = Host::new(learnable_registry(&db), baseline_env());

    let pinned = PreviewPins {
        main: Some(ModelPin {
            connection: "brain".to_string(),
            model: "gpt-5.6".to_string(),
        }),
        spotter: Some(ModelPin {
            connection: "brain".to_string(),
            model: "gpt-5.6-terra".to_string(),
        }),
        triage: Some(TriagePin::Shared),
    };
    let mut body = CreateSession::new(one.clone());
    body.env = Some(caller_env(&roots));
    body.pins = Some(pinned.clone());
    let starting = host
        .create(body, Lineage::default())
        .expect("a pinned creation is accepted");
    let state = started_state(&starting).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    assert_eq!(
        state["session_identity"]["inference"]["main"]["model"],
        "gpt-5.6"
    );
    assert_eq!(
        legacy_pick_counts(&db, &scope),
        (0, 0),
        "a pinned role is not an explicit pick"
    );

    let mut body = CreateSession::new(one.clone());
    body.env = Some(caller_env(&roots));
    body.options.connection = Some("brain".to_string());
    body.options.model = Some("gpt-5.5".to_string());
    body.options.triage = Some(TriageChoice::Shared);
    body.pins = Some(pinned);
    let starting = host
        .create(body, Lineage::default())
        .expect("an explicit creation is accepted");
    let state = started_state(&starting).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    assert_eq!(
        state["session_identity"]["inference"]["main"]["model"], "gpt-5.5",
        "the explicit main won over its pin"
    );
    assert_eq!(
        legacy_pick_counts(&db, &scope),
        (1, 0),
        "the explicit main is remembered; a shared triage names no client"
    );

    host.swansong().shut_down().await;
}

/// A pin whose connection is gone fails like an explicit choice: the creation
/// is refused before an id is reserved, and no observation is recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unavailable_pin_fails_and_records_nothing() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    record_launch_models(
        &Observations::at(db.clone()),
        &scope(&one),
        "gpt-5.6",
        "gpt-5.6-terra",
        ObservationTriage::Shared,
    );
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    let response = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": one.clone(),
            "env": caller_env(&roots),
            "pins": {"main": {"connection": "missing", "model": "gone-model"}},
        }))
        .await;
    response
        .assert_status(400)
        .assert_body_contains("not configured");
    assert_eq!(
        host.observations.all().len(),
        1,
        "a refused creation records no observation"
    );
    assert!(host.ids().is_empty(), "nothing was minted");
    host.swansong().shut_down().await;
}
