//! Launch observations at the host boundary (docs/state-store.md): preview and
//! creation resolve from one snapshot, every started creation records one
//! complete row, and previews, failed starts, and resumes record none.

use super::*;
use crate::config::env::Lineage;
use crate::config::history::{History, Pick, Scope, now};
use crate::config::observations::{Observation, ObservationTriage, Observations};
use crate::config::user_config::{InferenceConfig, ModelSelection};
use crate::host::starting::Starting;
use crate::inference::TriageChoice;
use crate::protocol::sessions::CreateSession;
use crate::record::log::Provider;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The one state database the registry, the host, and the fixture all share.
pub(super) fn state_db(roots: &Roots) -> PathBuf {
    roots.0.join("state.db")
}

/// A registry with one OpenAI connection whose capabilities come from the
/// seeded in-memory catalog, so a create boots without reaching a provider.
/// History — and so the host's observations — lives in `state_db`.
pub(super) fn learnable_registry(state_db: &Path) -> crate::inference::InferenceRegistry {
    crate::inference::api::seed_codex_catalog(Provider::OpenAI, "");
    let config = InferenceConfig::from_toml(
        r#"
[connections.brain]
provider = "openai"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
    )
    .expect("a config naming one env-backed connection parses");
    let env = crate::config::env_table::EnvSnapshot::new(
        [("OPENAI_KEY".to_string(), "test-secret".to_string())].into(),
    )
    .expect("a valid environment");
    crate::inference::InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &env,
        &Arc::new(crate::platform::secrets::Secrets::in_memory()),
    )
    .expect("the registry loads")
    .with_history(History::at(state_db.to_path_buf()))
}

pub(super) fn scope(cwd: &Path) -> Scope {
    Scope::for_request(cwd, None)
}

fn selection(connection: &str, model: &str) -> ModelSelection {
    ModelSelection {
        connection: connection.to_string(),
        provider: Provider::OpenAI,
        model: model.to_string(),
    }
}

/// One launch recorded before the host starts, so both preview and create have
/// a learned main, spotter, and shared triage to resolve from.
fn record_launch(store: &Observations, scope: &Scope) {
    record_launch_models(
        store,
        scope,
        "gpt-5.6",
        "gpt-5.6-terra",
        ObservationTriage::Shared,
    );
}

/// One launch with explicit main and spotter models, for scopes whose learned
/// outcomes must compete, and a triage outcome chosen per test.
pub(super) fn record_launch_models(
    store: &Observations,
    scope: &Scope,
    main: &str,
    spotter: &str,
    triage: ObservationTriage,
) {
    store.record(&Observation::new(
        now(),
        scope,
        &selection("brain", main),
        &selection("brain", spotter),
        triage,
    ));
}

pub(super) fn caller_env(roots: &Roots) -> BTreeMap<String, String> {
    let home = roots.0.join("caller-home");
    std::fs::create_dir_all(&home).unwrap();
    [
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
        (
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_default(),
        ),
    ]
    .into_iter()
    .collect()
}

pub(super) fn assert_complete_row(
    row: &Observation,
    scope: &Scope,
    main: (&str, &str),
    spotter: (&str, &str),
    triage: &ObservationTriage,
) {
    assert!(row.at > 0, "a row carries its creation time");
    assert_eq!(row.cwd, scope.cwd.to_string_lossy().into_owned());
    assert_eq!(row.config_key, scope.config_key);
    assert_eq!(
        (row.main_connection.as_str(), row.main_model.as_str()),
        main
    );
    assert_eq!(
        (row.spotter_connection.as_str(), row.spotter_model.as_str()),
        spotter
    );
    assert_eq!(&row.triage, triage);
}

fn assert_learned_identity(state: &Value) {
    assert_eq!(failure_reason(state), "", "the session started");
    let inference = &state["session_identity"]["inference"];
    assert_eq!(inference["main"]["connection"], "brain");
    assert_eq!(inference["main"]["model"], "gpt-5.6");
    assert_eq!(inference["spotter"]["connection"], "brain");
    assert_eq!(inference["spotter"]["model"], "gpt-5.6-terra");
    assert_eq!(inference["triage"]["shared"], true);
}

/// A creation whose `Starting` handle the test holds: the session's state once
/// preparation has finished, never waiting for the agent loop to settle.
/// `Starting::finished` is the create-finished signal — it resolves at
/// `Starting::started`, which the creation path calls last, after the
/// observation row and the pick writes — so its state carries everything the
/// adoption assertions read. A failure's retained starting state is where it
/// stopped.
pub(super) async fn started_state(starting: &Starting) -> Value {
    let body = match starting.finished().await {
        Ok(session) => session.state_json(),
        Err(_) => starting.state_json(),
    };
    json(&body)
}

/// A creation made through the host's `/sessions` route, which answers only the
/// id: wait, bounded, for the launch to record its observation row, then read
/// the hosted state without `wait=settled`. Adoption inserts the hosted entry
/// before the row is written, so a present row means the launch is adopted with
/// everything these assertions read in place. They are about what was adopted
/// and recorded, not about the agent loop parking.
pub(super) async fn recorded_creation(
    host: &Host,
    server: &TestServer<impl trillium::Handler>,
    id: &str,
    rows: usize,
) -> Value {
    host.wait_until("the creation records its launch", || {
        host.observations.all().len() == rows
    })
    .await;
    let state = server.get(&format!("/sessions/{id}/v1/state")).await;
    state.assert_status(200);
    json(state.body())
}

/// A preview reports the learned defaults creation would use, and a repeat is
/// byte-identical: it mints no session and records no observation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_reflects_learning_and_records_nothing() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let scope = scope(&one);
    record_launch(&Observations::at(db.clone()), &scope);
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    let preview = async || {
        let response = server
            .build(trillium::Method::Query, "/sessions")
            .with_json_body(&serde_json::json!({"cwd": one.clone()}))
            .await;
        response.assert_status(200);
        response.body().to_string()
    };
    let first_bytes = preview().await;
    let first: Value = json(&first_bytes);
    assert_eq!(first["effective"]["main"]["value"]["connection"], "brain");
    assert_eq!(first["effective"]["main"]["value"]["model"], "gpt-5.6");
    assert_eq!(first["effective"]["main"]["source"], "history");
    assert_eq!(
        first["effective"]["spotter"]["value"]["model"],
        "gpt-5.6-terra"
    );
    assert_eq!(first["effective"]["spotter"]["source"], "history");
    assert_eq!(first["effective"]["triage"]["value"]["mode"], "shared");
    assert_eq!(first["effective"]["triage"]["source"], "history");

    assert_eq!(
        preview().await,
        first_bytes,
        "a repeated preview is byte-identical"
    );
    assert_eq!(
        host.observations.all().len(),
        1,
        "a preview records no observation"
    );
    assert!(host.ids().is_empty(), "a preview mints nothing");
    host.swansong().shut_down().await;
}

/// An interactive creation and a delegate creation both resolve omitted roles
/// from the learned ranking and each add exactly one complete row. An explicit
/// separate triage that names main stays separate in the row.
// One scenario read top to bottom: the omitted roles come from the same
// ranking over launch observations for an interactive create, a delegate
// create, and a separate-triage create in turn.
#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creations_record_one_complete_learned_row_each() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let two = roots.0.join("two");
    let one_scope = scope(&one);
    let two_scope = scope(&two);
    record_launch(&Observations::at(db.clone()), &one_scope);
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    // Interactive: the host route, with every role omitted.
    let created = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": one.clone(),
            "env": caller_env(&roots),
        }))
        .await;
    created.assert_status(201);
    let id = json(created.body())["id"]
        .as_str()
        .expect("the creation answers its id")
        .to_string();
    assert_learned_identity(&recorded_creation(&host, &server, &id, 2).await);
    let rows = host.observations.all();
    assert_eq!(rows.len(), 2, "the seed plus exactly one interactive row");
    assert_complete_row(
        &rows[1],
        &one_scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );

    // Delegate: the creation an in-session `agents__create` makes, with a
    // creator lineage and every role omitted.
    let mut delegate = CreateSession::new(two.clone());
    delegate.env = Some(caller_env(&roots));
    let starting = host
        .create(
            delegate,
            Lineage {
                created_by: Some("parent".to_string()),
                succeeds: None,
            },
        )
        .expect("a delegate creation is accepted");
    let state = started_state(&starting).await;
    assert_learned_identity(&state);
    let rows = host.observations.all();
    assert_eq!(rows.len(), 3, "the delegate adds exactly one row");
    assert_complete_row(
        &rows[2],
        &two_scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );

    // A separate triage that names main's connection and model is still a
    // separate outcome, and does not collapse into Shared.
    let mut separate = CreateSession::new(one.clone());
    separate.env = Some(caller_env(&roots));
    separate.options.triage = Some(TriageChoice::Separate {
        connection: Some("brain".to_string()),
        model: "gpt-5.6".to_string(),
        auto_choice: false,
    });
    let starting = host
        .create(
            separate,
            Lineage {
                created_by: Some("parent".to_string()),
                succeeds: None,
            },
        )
        .expect("a separate-triage creation is accepted");
    let state = started_state(&starting).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    assert_eq!(
        state["session_identity"]["inference"]["triage"]["shared"],
        false
    );
    assert_eq!(
        state["session_identity"]["inference"]["triage"]["model"],
        "gpt-5.6"
    );
    let rows = host.observations.all();
    assert_eq!(rows.len(), 4, "the separate create adds exactly one row");
    assert_complete_row(
        &rows[3],
        &one_scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Separate {
            connection: "brain".to_string(),
            model: "gpt-5.6".to_string(),
        },
    );
    host.swansong().shut_down().await;
}

/// A legacy explicit pick still supplies the omitted default, but it is not
/// launch evidence: the observations table stays empty.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_picks_do_not_become_observations() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    let scope = scope(&one);
    History::at(db.clone()).record(&Pick {
        at: now(),
        cwd: scope.cwd.to_string_lossy().into_owned(),
        config_key: scope.config_key.clone(),
        connection: "brain".to_string(),
        provider: Provider::OpenAI.to_string(),
        model: "gpt-5.6".to_string(),
    });
    let host = Host::new(learnable_registry(&db), baseline_env());
    assert!(
        host.observations.all().is_empty(),
        "a legacy pick is not an observation"
    );
    let server = host_server(&host).await;
    let response = server
        .build(trillium::Method::Query, "/sessions")
        .with_json_body(&serde_json::json!({"cwd": one}))
        .await;
    response.assert_status(200);
    let preview = json(response.body());
    assert_eq!(preview["effective"]["main"]["value"]["model"], "gpt-5.6");
    assert_eq!(preview["effective"]["main"]["source"], "history");
    assert!(
        host.observations.all().is_empty(),
        "reading a legacy pick never writes launch evidence"
    );
    host.swansong().shut_down().await;
}

/// A creation whose preparation fails after resolution, and a resume, record
/// no observation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_start_and_a_resume_record_nothing() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let one = roots.0.join("one");
    record_launch(&Observations::at(db.clone()), &scope(&one));
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;
    let before = host.observations.all().len();

    // Resolution succeeds on the learned main; preparation then fails loading
    // the named config, so no session adopts.
    let state = created_state(
        &server,
        &serde_json::json!({
            "name": "failed",
            "cwd": one.clone(),
            "config": "missing.toml",
            "env": caller_env(&roots),
        }),
    )
    .await;
    assert_eq!(
        failure_reason(&state),
        "could not prepare session: could not load role config",
        "the creation failed loading the named config, not later"
    );
    assert_eq!(
        host.observations.all().len(),
        before,
        "a failed start records no observation"
    );

    archived::write_session(&one, "dormant", "Dormant work");
    let resumed = server
        .patch("/sessions/dormant")
        .with_json_body(&serde_json::json!({"state": "active", "cwd": one}))
        .await;
    resumed.assert_status(200);
    assert_eq!(
        host.observations.all().len(),
        before,
        "a resume records no observation"
    );
    host.swansong().shut_down().await;
}
/// Preview and creation from inside a managed worktree resolve under the
/// worktree's project, not the worktree path: launches recorded under each
/// compete, both surfaces pick the project's, and the creation records its row
/// under the project scope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_cwd_previews_and_creates_under_the_project_scope() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let project = roots.0.join("project");
    std::fs::create_dir_all(&project).unwrap();
    crate::host::worktree::testing::repository(&project);
    let worktree = crate::host::worktree::add(
        &project,
        "wt-scope",
        &project,
        &crate::config::env_table::ChildEnv::default(),
    )
    .expect("the worktree is created")
    .path;
    let project_scope = scope(&project);
    let worktree_scope = scope(&worktree);
    assert_ne!(
        project_scope.cwd, worktree_scope.cwd,
        "the two scopes differ before projection"
    );
    let store = Observations::at(db.clone());
    record_launch_models(
        &store,
        &project_scope,
        "gpt-5.6",
        "gpt-5.6-terra",
        ObservationTriage::Shared,
    );
    record_launch_models(
        &store,
        &worktree_scope,
        "gpt-5.6-terra",
        "gpt-5.6",
        ObservationTriage::Shared,
    );
    let host = Host::new(learnable_registry(&db), baseline_env());
    let server = host_server(&host).await;

    // Preview from the worktree picks the project's learned main, not the
    // launch recorded under the worktree path.
    let response = server
        .build(trillium::Method::Query, "/sessions")
        .with_json_body(&serde_json::json!({"cwd": worktree.clone()}))
        .await;
    response.assert_status(200);
    let preview = json(response.body());
    assert_eq!(
        preview["effective"]["main"]["value"]["model"], "gpt-5.6",
        "the project's launch wins, not the worktree path's"
    );
    assert_eq!(preview["effective"]["main"]["source"], "history");

    // Creation from the same path resolves the same main and records its row
    // under the project scope.
    let created = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": worktree.clone(),
            "env": caller_env(&roots),
        }))
        .await;
    created.assert_status(201);
    let id = json(created.body())["id"]
        .as_str()
        .expect("the creation answers its id")
        .to_string();
    let state = recorded_creation(&host, &server, &id, 3).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    assert_eq!(
        state["session_identity"]["inference"]["main"]["model"],
        "gpt-5.6"
    );
    let rows = host.observations.all();
    assert_eq!(rows.len(), 3, "the two launches plus this creation");
    assert_complete_row(
        &rows[2],
        &project_scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );
    host.swansong().shut_down().await;
}

/// An explicit shared triage overrides the learned separate one, and the row
/// records the shared outcome the session actually ran with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_shared_triage_overrides_a_learned_separate() {
    let roots = Roots::new();
    let db = state_db(&roots);
    let two = roots.0.join("two");
    let scope = scope(&two);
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

    // The ranking alone chooses the separate triage.
    let response = server
        .build(trillium::Method::Query, "/sessions")
        .with_json_body(&serde_json::json!({"cwd": two.clone()}))
        .await;
    response.assert_status(200);
    let preview = json(response.body());
    assert_eq!(preview["effective"]["triage"]["value"]["mode"], "separate");
    assert_eq!(
        preview["effective"]["triage"]["value"]["model"],
        "gpt-5.6-terra"
    );
    assert_eq!(preview["effective"]["triage"]["source"], "history");

    // An explicit Shared wins over it, and the row records what ran.
    let created = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": two.clone(),
            "triage": {"mode": "shared"},
            "env": caller_env(&roots),
        }))
        .await;
    created.assert_status(201);
    let id = json(created.body())["id"]
        .as_str()
        .expect("the creation answers its id")
        .to_string();
    let state = recorded_creation(&host, &server, &id, 2).await;
    assert_eq!(failure_reason(&state), "", "the session started");
    assert_eq!(
        state["session_identity"]["inference"]["triage"]["shared"], true,
        "the explicit shared choice ran"
    );
    let rows = host.observations.all();
    assert_eq!(rows.len(), 2, "the launch plus this creation");
    assert_complete_row(
        &rows[1],
        &scope,
        ("brain", "gpt-5.6"),
        ("brain", "gpt-5.6-terra"),
        &ObservationTriage::Shared,
    );
    host.swansong().shut_down().await;
}
