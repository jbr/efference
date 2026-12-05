//! Resolution tests. The properties that matter are *independence* (one bad field
//! never empties another) and *agreement* (what preview reports is what creation
//! builds), so most of these assert one field while a neighbour stays resolved.

use super::*;
use crate::config::env_table::EnvSnapshot;
use crate::config::observations::ranking::Ranking;
use crate::config::observations::{Observation, ObservationTriage};
use crate::config::user_config::InferenceConfig;
use crate::platform::secrets::Secrets;
use std::path::Path;
use std::sync::Arc;

fn registry(toml: &str) -> InferenceRegistry {
    let config = InferenceConfig::from_toml(toml).unwrap();
    let environment = EnvSnapshot::new(
        [
            ("ANTHROPIC_KEY".to_string(), "secret".to_string()),
            ("OPENAI_KEY".to_string(), "other".to_string()),
        ]
        .into(),
    )
    .unwrap();
    InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &environment,
        &Arc::new(Secrets::in_memory()),
    )
    .unwrap()
}

/// One anthropic connection named `main`, with no defaults. Tests that need a
/// resolved main pass it explicitly; an omitted model is the ordinary
/// no-past-pick state (one `Required` issue, other fields independent).
fn one_connection() -> InferenceRegistry {
    registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    )
}

/// An explicit main model on the `main` connection, for tests that need main
/// resolved while something else is under test.
fn main_options() -> SessionOptions {
    options(serde_json::json!({"connection": "main", "model": "claude-sonnet-4-5"}))
}

/// A registry with a history store in a temporary directory, so resolution
/// tests can seed past picks. The scope keys on the same directory, which stays
/// until the returned guard drops.
fn historied(
    toml: &str,
) -> (
    InferenceRegistry,
    crate::config::history::History,
    crate::config::history::Scope,
    tempfile::TempDir,
) {
    let dir = crate::platform::testing::temp_dir("resolve");
    let store = crate::config::history::History::at(dir.path().join("state.db"));
    let registry = registry(toml);
    let scope = crate::config::history::Scope {
        cwd: dir.path().to_path_buf(),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
    };
    (registry, store, scope, dir)
}

fn options(json: serde_json::Value) -> SessionOptions {
    serde_json::from_value(json).expect("a session options body")
}

fn codes(resolved: &ResolvedOptions) -> Vec<(&str, IssueCode)> {
    resolved
        .issues
        .iter()
        .map(|issue| (issue.field.as_ref(), issue.code))
        .collect()
}

/// **The effective triage is what creation would build.** An omitted triage
/// shares the main client, so reporting `shared` here describes the session
/// the host creates — with no triage client of its own.
#[test]
fn an_omitted_triage_shares_main() {
    let registry = one_connection();
    let resolved = registry.resolve_options(&main_options(), None, None);
    assert_eq!(resolved.issues, vec![]);
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::SharedMain)
    );
    // The same resolution, prepared for creation, has no triage client.
    assert!(registry.prepare(resolved).unwrap().triage().is_none());
}

/// With nothing configured, triage shares main — and says so, so a client can tell
/// the two reasons for `shared` apart.
#[test]
fn an_omitted_triage_with_no_default_shares_main() {
    let resolved = one_connection().resolve_options(&main_options(), None, None);
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::SharedMain)
    );
}

/// An explicit `shared` reports the request as its source rather than the
/// fallback — the wire still accepts a pinned share even though the form no
/// longer offers one (there is nothing to pin against).
#[test]
fn an_explicit_shared_triage_reports_the_request() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let resolved = registry.resolve_options(
        &SessionOptions {
            connection: Some("main".to_string()),
            model: Some("claude-sonnet-4-5".to_string()),
            triage: Some(TriageChoice::Shared),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::Request)
    );
    assert!(registry.prepare(resolved).unwrap().triage().is_none());
}

/// **Fields are independent.** An unusable spotter must not take the main
/// selection, the triage, or the effort down with it — a form showing one error
/// still shows every other resolved value.
#[test]
fn an_unresolvable_role_leaves_every_other_field_resolved() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({
            "connection": "main",
            "model": "claude-sonnet-4-5",
            "spotter_connection": "absent",
            "spotter_model": "whatever",
            "effort": "high",
        })),
        None,
        None,
    );
    assert_eq!(
        codes(&resolved),
        [("spotter_model", IssueCode::InvalidSelection)]
    );
    assert_eq!(resolved.effective.spotter.value, None);
    assert_eq!(resolved.effective.spotter.source, None);
    assert_eq!(
        resolved
            .effective
            .main
            .value
            .as_ref()
            .map(|s| s.model.as_str()),
        Some("claude-sonnet-4-5")
    );
    assert_eq!(resolved.effective.effort.value.as_deref(), Some("high"));
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
}

/// Past picks are the omitted-branch default: the aggregate answers when the
/// project has no mass of its own, and reports the history branch.
#[test]
fn an_omitted_model_defaults_to_the_history_aggregate() {
    let (registry, store, scope, _dir) = historied(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let now = crate::config::history::now();
    store.record(&crate::config::history::Pick {
        at: now,
        cwd: "/code/elsewhere".to_string(),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
        connection: "main".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-4-5".to_string(),
    });
    let resolved =
        registry.resolve_options(&SessionOptions::default(), None, Some((&store, &scope)));
    assert_eq!(resolved.issues, vec![]);
    let main = resolved.effective.main.value.expect("a history default");
    assert_eq!(main.model, "claude-opus-4-5");
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::History)
    );
}

/// Project mass elects the project mode over a heavier aggregate.
#[test]
fn project_mass_elects_the_project_mode_in_resolution() {
    let (registry, store, scope, _dir) = historied(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let now = crate::config::history::now();
    for _ in 0..6 {
        store.record(&crate::config::history::Pick {
            at: now,
            cwd: scope.cwd.to_string_lossy().into_owned(),
            config_key: scope.config_key.clone(),
            connection: "main".to_string(),
            provider: "anthropic".to_string(),
            model: "claude-sonnet-4-5".to_string(),
        });
    }
    for _ in 0..20 {
        store.record(&crate::config::history::Pick {
            at: now,
            cwd: "/code/elsewhere".to_string(),
            config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
            connection: "other".to_string(),
            provider: "anthropic".to_string(),
            model: "claude-opus-4-5".to_string(),
        });
    }
    let resolved =
        registry.resolve_options(&SessionOptions::default(), None, Some((&store, &scope)));
    let main = resolved.effective.main.value.expect("a project default");
    assert_eq!(main.connection, "main");
    assert_eq!(main.model, "claude-sonnet-4-5");
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::History)
    );
}

/// A remembered connection that is no longer configured falls through to the
/// refusal silently — no request named it, so there is no invalid-selection
/// issue, just the ordinary omitted-model one.
#[test]
fn a_stale_history_pick_falls_through_to_the_refusal() {
    let (registry, store, scope, _dir) = historied(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let now = crate::config::history::now();
    store.record(&crate::config::history::Pick {
        at: now,
        cwd: scope.cwd.to_string_lossy().into_owned(),
        config_key: scope.config_key.clone(),
        connection: "retired".to_string(),
        provider: "anthropic".to_string(),
        model: "old-model".to_string(),
    });
    let resolved =
        registry.resolve_options(&SessionOptions::default(), None, Some((&store, &scope)));
    assert_eq!(codes(&resolved), [("model", IssueCode::Required)]);
    assert_eq!(resolved.effective.main.value, None);
}

/// A host with no past pick is the ordinary first-run state. It leaves an
/// editable response — one issue on `model`, every independent field resolved —
/// rather than an empty one the form cannot open on.
#[test]
fn a_missing_main_default_still_resolves_the_independent_fields() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let resolved =
        registry.resolve_options(&options(serde_json::json!({"effort": "high"})), None, None);
    assert_eq!(codes(&resolved), [("model", IssueCode::Required)]);
    assert_eq!(resolved.effective.main.value, None);
    assert_eq!(resolved.effective.effort.value.as_deref(), Some("high"));
    // The spotter borrows main's provider, so it has nothing to resolve from —
    // and adds no second issue for the one mistake.
    assert_eq!(resolved.effective.spotter.value, None);
}

/// Two unrelated mistakes are two issues, not the first one found: a selection
/// that names nothing, and a field that was retired.
#[test]
fn independent_issues_survive_together() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"connection": "absent", "model": "m", "temperature": 200})),
        None,
        None,
    );
    assert_eq!(
        codes(&resolved),
        [
            ("model", IssueCode::InvalidSelection),
            ("temperature", IssueCode::Retired),
        ]
    );
}

/// An explicit temperature is a retired request: refused with an actionable
/// message, and with no effective value or source because no new session has one.
#[test]
fn an_explicit_temperature_is_refused_as_retired() {
    let request = |temperature: Option<serde_json::Value>| {
        let mut request = serde_json::json!({
            "connection": "main",
            "model": "claude-sonnet-4-5",
        });
        if let Some(temperature) = temperature {
            request["temperature"] = temperature;
        }
        options(request)
    };

    // Presence is the whole test: any non-null value an old client might still
    // send is refused, including one that is not a number at all.
    for temperature in [
        serde_json::json!(42),
        serde_json::json!("hot"),
        serde_json::json!(true),
        serde_json::json!({"value": 42}),
        serde_json::json!([42]),
    ] {
        let resolved = one_connection().resolve_options(&request(Some(temperature)), None, None);
        assert_eq!(codes(&resolved), [("temperature", IssueCode::Retired)]);
        assert!(resolved.issues[0].message.contains("provider default"));
    }

    // Omitted, and an explicit JSON null, are the same non-request.
    for temperature in [None, Some(serde_json::Value::Null)] {
        let resolved = one_connection().resolve_options(&request(temperature), None, None);
        assert_eq!(codes(&resolved), []);
    }
}

/// An omitted effort is a known omission — a value the wire will not carry —
/// which is a different answer from a field that failed to resolve.
#[test]
fn an_omitted_effort_is_an_omission_not_a_failure() {
    let resolved = one_connection().resolve_options(&SessionOptions::default(), None, None);
    assert_eq!(resolved.effective.effort.value, None);
    assert_eq!(
        resolved.effective.effort.source,
        Some(SelectionSource::ProviderDefault)
    );
}

/// The request takes precedence over the project config, which takes precedence over omission.
#[test]
fn request_effort_beats_project_effort_which_beats_omission() {
    let registry = one_connection();
    let requested = registry.resolve_options(
        &options(serde_json::json!({"effort": "high"})),
        Some("medium"),
        None,
    );
    assert_eq!(requested.effective.effort.value.as_deref(), Some("high"));
    assert_eq!(
        requested.effective.effort.source,
        Some(SelectionSource::Request)
    );
    let inherited = registry.resolve_options(&SessionOptions::default(), Some("medium"), None);
    assert_eq!(inherited.effective.effort.value.as_deref(), Some("medium"));
    assert_eq!(
        inherited.effective.effort.source,
        Some(SelectionSource::ProjectConfig)
    );
}

/// **Naming the connection makes the model a native id.** OpenRouter ids contain a
/// slash of their own, so the slug grammar cannot tell `work/x` the connection
/// from `anthropic/claude` the model — the split spelling has no such ambiguity.
#[test]
fn an_explicit_connection_makes_a_slash_bearing_model_a_native_id() {
    let registry = registry(
        r#"
[connections.main]
provider = "openrouter"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let resolved = registry.resolve_options(
        &options(serde_json::json!({"connection": "main", "model": "anthropic/claude-sonnet-4-5"})),
        None,
        None,
    );
    assert_eq!(resolved.issues, vec![]);
    let main = resolved
        .effective
        .main
        .value
        .expect("an explicit selection");
    assert_eq!(main.connection, "main");
    assert_eq!(main.model, "anthropic/claude-sonnet-4-5");
}

/// The slug spelling still resolves, so one opaque string remains a usable way to
/// name a model — what the CLI flags and the `create` tool pass.
#[test]
fn the_slug_spelling_still_names_a_connection_and_a_model() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"model": "main/claude-opus-4-5"})),
        None,
        None,
    );
    assert_eq!(resolved.issues, vec![]);
    let main = resolved.effective.main.value.expect("a slug selection");
    assert_eq!(
        (main.connection.as_str(), main.model.as_str()),
        ("main", "claude-opus-4-5")
    );
}

/// A connection the host does not have is disprovable, so it is an issue — not a
/// silent native id on whatever connection the defaults happened to name.
#[test]
fn an_unknown_connection_is_an_issue() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"connection": "absent", "model": "m"})),
        None,
        None,
    );
    assert_eq!(codes(&resolved), [("model", IssueCode::InvalidSelection)]);
    assert_eq!(resolved.effective.main.value, None);
}

/// A model name the host has no catalog for is *not* disprovable, so it resolves
/// unquestioned: "could not validate" reads the same as "nothing known wrong".
#[test]
fn an_unknown_model_on_a_known_connection_resolves() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"connection": "main", "model": "not-a-real-model"})),
        None,
        None,
    );
    assert_eq!(resolved.issues, vec![]);
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("not-a-real-model".to_string())
    );
}

/// A form has a selected connection before it has a model. There is no provider-default
/// main model to stand in, so the honest answer is that one is still needed.
#[test]
fn a_connection_without_a_model_asks_for_a_model() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"connection": "main"})),
        None,
        None,
    );
    assert_eq!(codes(&resolved), [("model", IssueCode::Required)]);
    assert_eq!(resolved.effective.main.value, None);
}

/// An invalid explicit override never silently becomes the default: the form must
/// show the edit as rejected, not quietly replace it.
#[test]
fn an_invalid_override_does_not_fall_back_to_the_default() {
    let resolved = one_connection().resolve_options(
        &options(serde_json::json!({"connection": "absent", "model": "m"})),
        None,
        None,
    );
    assert_eq!(resolved.effective.main.value, None);
    assert_eq!(resolved.effective.main.source, None);
}

/// A disabled connection is configured but unusable, and says which of the two it
/// is — the operator turned it off, rather than a credential failing to load.
#[test]
fn a_disabled_connection_is_an_unavailable_one() {
    let registry = registry(
        r#"
[connections.off]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
disabled = true
"#,
    );
    let resolved = registry.resolve_options(
        &options(serde_json::json!({"connection": "off", "model": "m"})),
        None,
        None,
    );
    assert_eq!(
        codes(&resolved),
        [("model", IssueCode::UnavailableConnection)]
    );
}

/// A separate triage reads the text view (docs/triage.md), so a triage model of
/// another wire format than main's is a valid draft, and creation accepts it.
#[test]
fn a_cross_dialect_triage_is_valid() {
    let registry = registry(
        r#"
[connections.messages]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.responses]
provider = "openai"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
    );
    let resolved = registry.resolve_options(
        &options(serde_json::json!({
            "connection": "messages",
            "model": "claude-sonnet-4-5",
            "triage": {"mode": "separate", "connection": "responses", "model": "gpt-5.6"},
        })),
        None,
        None,
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert!(matches!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Separate { .. })
    ));
}

/// An omitted spotter takes `[defaults].spotter` before the main provider's own
/// cheap-band pick, and names which branch it used.
#[test]
fn an_omitted_spotter_prefers_the_configured_default_to_the_main_provider() {
    let configured = registry(
        r#"
[defaults]
spotter = "spot/claude-haiku-4-5"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.spot]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    )
    .resolve_options(&main_options(), None, None);
    assert_eq!(
        configured.effective.spotter.source,
        Some(SelectionSource::UserDefault)
    );
    assert_eq!(
        configured.effective.spotter.value.map(|s| s.connection),
        Some("spot".to_string())
    );

    let borrowed = one_connection().resolve_options(&main_options(), None, None);
    assert_eq!(
        borrowed.effective.spotter.source,
        Some(SelectionSource::MainProvider)
    );
    assert_eq!(
        borrowed.effective.spotter.value.map(|s| s.model),
        Some("claude-haiku-4-5".to_string())
    );
}

/// **Preview and creation agree.** The selections creation boots with are the ones
/// preview reported — the whole reason both go through one resolution.
#[test]
fn creation_prepares_exactly_the_selections_preview_reports() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    );
    let options = options(serde_json::json!({
        "connection": "main",
        "model": "claude-sonnet-4-5",
        "spotter_connection": "other",
        "spotter_model": "claude-haiku-4-5",
        // `thinking` and `effort` are knobs a pre-removal client may still send:
        // the body must decode, and resolution ignores both.
        "triage": {"mode": "separate", "connection": "main", "model": "claude-haiku-4-5",
                   "auto_choice": true, "thinking": true, "effort": "low"},
    }));
    let resolved = registry.resolve_options(&options, None, None);
    let effective = resolved.effective.clone();
    let prepared = registry.prepare(resolved).expect("a clean draft boots");
    assert_eq!(Some(prepared.main().0.clone()), effective.main.value);
    assert_eq!(Some(prepared.spotter().0.clone()), effective.spotter.value);
    let (selection, _, triage_options) = prepared.triage().expect("a separate triage client");
    let EffectiveTriage::Separate {
        selection: previewed,
        auto_choice,
    } = effective.triage.value.expect("a previewed triage")
    else {
        panic!("an explicit separate choice previews as separate");
    };
    assert_eq!(*selection, previewed);
    assert_eq!(auto_choice, triage_options.auto_choice);
    assert!(
        !triage_options.thinking && triage_options.effort.is_none(),
        "a live triage takes no reasoning from the request, whatever the request says"
    );
}

/// Creation refuses a draft preview flagged, rather than booting past it.
#[test]
fn creation_refuses_a_draft_with_issues() {
    let registry = one_connection();
    let resolved = registry.resolve_options(
        &options(serde_json::json!({
            "connection": "main",
            "model": "claude-sonnet-4-5",
            "temperature": 42,
        })),
        None,
        None,
    );
    // `SessionInference` has no Debug — it holds credential material — so the
    // refusal is read out of the Err arm rather than unwrapped.
    let Err(error) = registry.prepare(resolved) else {
        panic!("a draft with a retired temperature unexpectedly prepared");
    };
    assert!(error.to_string().contains("temperature"), "{error}");
}

/// The operator receives the loader's own words at creation, but not on the wire: a
/// credential error may name an environment key or a keychain item, and the
/// preview response is the one surface that is not certainly local.
#[test]
fn a_credential_loader_error_reaches_creation_but_not_the_response() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ABSENT_KEY" }
"#,
    );
    let resolved = registry.resolve_options(
        &options(serde_json::json!({"connection": "main", "model": "m"})),
        None,
        None,
    );
    let issue = resolved.issues.first().expect("an unavailable connection");
    assert_eq!(issue.code, IssueCode::UnavailableConnection);
    let wire = serde_json::to_string(&resolved).unwrap();
    assert!(!wire.contains("ABSENT_KEY"), "{wire}");
    let Err(error) = registry.prepare(resolved) else {
        panic!("an unavailable connection unexpectedly prepared");
    };
    assert!(error.to_string().contains("ABSENT_KEY"), "{error}");
}

/// A registry with a decision-model connection beside an ordinary one
/// (docs/permissions.md): `typesafe` serves the decisions route only.
fn with_a_decision_connection() -> InferenceRegistry {
    registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.typesafe]
provider = "typesafe"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
    )
}

/// **A decision-model provider can back the spotter and nothing else.** It
/// produces no assistant turn, so a role that runs one is refused at resolution
/// — which is the invariant every `inference_dialect()` reader downstream rests
/// on (docs/transport.md).
#[test]
fn a_decision_connection_is_refused_for_the_main_model() {
    let resolved = with_a_decision_connection().resolve_options(
        &options(serde_json::json!({
            "connection": "typesafe",
            "model": "jev-latest",
        })),
        None,
        None,
    );
    assert_eq!(codes(&resolved), [("model", IssueCode::InvalidSelection)]);
    assert_eq!(resolved.effective.main.value, None);
}

/// The same refusal for triage, which sends requests of its own.
#[test]
fn a_decision_connection_is_refused_for_triage() {
    let resolved = with_a_decision_connection().resolve_options(
        &options(serde_json::json!({
            "connection": "main",
            "model": "claude-sonnet-4-5",
            "triage": {"mode": "separate", "connection": "typesafe", "model": "jev-latest"},
        })),
        None,
        None,
    );
    assert_eq!(codes(&resolved), [("triage", IssueCode::InvalidSelection)]);
}

/// The same connection is fine for the spotter, which is the whole point of it.
#[test]
fn a_decision_connection_backs_the_spotter() {
    let resolved = with_a_decision_connection().resolve_options(
        &options(serde_json::json!({
            "connection": "main",
            "model": "claude-sonnet-4-5",
            "spotter_connection": "typesafe",
            "spotter_model": "jev-latest",
        })),
        None,
        None,
    );
    assert_eq!(codes(&resolved), []);
    assert_eq!(
        resolved
            .effective
            .spotter
            .value
            .as_ref()
            .map(|s| s.model.as_str()),
        Some("jev-latest")
    );
}

/// A control client decodes the host's own types rather than a parallel copy of
/// them (docs/control-api.md), so what `QUERY /sessions` writes has to read back
/// as what it was. The bytes here are a live host's answer.
#[test]
fn a_hosts_preview_reads_back_as_what_it_wrote() {
    let wire = r#"{
        "effective": {
            "main": {"value": {"connection": "openrouter", "provider": "openrouter",
                               "model": "z-ai/glm-5.3-flash"}, "source": "user_default"},
            "spotter": {"value": {"connection": "typesafe", "provider": "typesafe",
                                  "model": "jev-latest"}, "source": "user_default"},
            "triage": {"value": {"mode": "shared"}, "source": "shared_main"},
            "effort": {"value": null, "source": "provider_default"}
        },
        "issues": [],
        "worktree": true
    }"#;
    let decoded: ResolvedOptions = serde_json::from_str(wire).expect("decode a preview");
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::from_str::<serde_json::Value>(wire).unwrap()
    );
    assert_eq!(
        decoded.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
}

/// `Provider` writes a display name wider than its configuration vocabulary: a
/// custom endpoint spells two config keys and serializes as one word
/// (docs/transport.md). Decoding has to accept what encoding produces, or a
/// client reading `GET /inference` from a host with a custom connection fails on
/// the whole response.
#[test]
fn every_provider_display_name_decodes_back() {
    use crate::record::log::{Provider, WireDialect};
    for provider in [
        Provider::Anthropic,
        Provider::OpenRouter,
        Provider::OpenAI,
        Provider::OpenAICodex,
        Provider::TypeSafe,
        Provider::Custom(WireDialect::Messages),
        Provider::Custom(WireDialect::Responses),
    ] {
        let encoded = serde_json::to_string(&provider).unwrap();
        assert_eq!(
            serde_json::from_str::<Provider>(&encoded).unwrap(),
            provider,
            "{encoded} did not read back"
        );
    }
}

/// With no spotter named anywhere, a connection to jev supplies it in preference
/// to the main provider's cheap band — first-party typesafe before OpenRouter —
/// while a main connection's own `spotter-model` takes precedence over both
/// (docs/permissions.md).
#[test]
fn a_reachable_decision_model_is_the_default_spotter() {
    let spotter = |toml: &str| {
        registry(toml)
            .resolve_options(&main_options(), None, None)
            .effective
            .spotter
    };
    let main = r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#;

    let routed = spotter(&format!(
        r#"{main}
[connections.router]
provider = "openrouter"
auth = {{ kind = "env", key = "ANTHROPIC_KEY" }}
"#
    ));
    assert_eq!(routed.source, Some(SelectionSource::DecisionConnection));
    let routed = routed.value.unwrap();
    assert_eq!(
        (routed.connection.as_str(), routed.model.as_str()),
        ("router", "typesafe/jev-1.14")
    );

    let both = spotter(&format!(
        r#"{main}
[connections.a-router]
provider = "openrouter"
auth = {{ kind = "env", key = "ANTHROPIC_KEY" }}

[connections.ts]
provider = "typesafe"
auth = {{ kind = "env", key = "ANTHROPIC_KEY" }}
"#
    ))
    .value
    .unwrap();
    assert_eq!(
        (both.connection.as_str(), both.model.as_str()),
        ("ts", "jev-1.14.0"),
        "first-party wins even when OpenRouter sorts first"
    );

    let own = spotter(&format!(
        r#"{}
spotter-model = "claude-haiku-4-5"

[connections.ts]
provider = "typesafe"
auth = {{ kind = "env", key = "ANTHROPIC_KEY" }}
"#,
        main.trim_end()
    ));
    assert_eq!(own.source, Some(SelectionSource::MainProvider));
    assert_eq!(own.value.unwrap().model, "claude-haiku-4-5");
}

/// With the host's catalog holding the provider's listing, the borrowed spotter
/// default is the newest `active` model on the `haiku` line; without it, the
/// compiled-in default (docs/model-catalog.md).
#[tokio::test]
async fn the_borrowed_spotter_default_reads_the_catalog() {
    let catalog = crate::inference::catalog::Catalog::new(None);
    let haiku = |id: &str, created: i64| crate::inference::api::ListedModel {
        created: Some(created),
        line: Some("haiku".into()),
        lifecycle: Some("active".into()),
        ..crate::inference::api::ListedModel::new(id)
    };
    catalog
        .refresh_with(
            "main",
            crate::record::log::Provider::Anthropic,
            crate::inference::catalog::CATALOG_TTL,
            || async {
                Ok(vec![
                    haiku("claude-haiku-4-5", 1),
                    haiku("claude-haiku-5-5", 2),
                ])
            },
        )
        .await;
    let resolved =
        one_connection()
            .with_catalog(catalog)
            .resolve_options(&main_options(), None, None);
    assert_eq!(
        resolved.effective.spotter.value.map(|s| s.model).as_deref(),
        Some("claude-haiku-5-5")
    );
    let unheld = one_connection()
        .with_catalog(crate::inference::catalog::Catalog::new(None))
        .resolve_options(&main_options(), None, None);
    assert_eq!(
        unheld.effective.spotter.value.map(|s| s.model).as_deref(),
        Some("claude-haiku-4-5")
    );
}
// --- Learned launch observations resolve omitted roles (docs/state-store.md) ---

const LEARNED_NOW: i64 = 1_800_000_000;

/// A main and a second connection, both able to serve a turn.
const LEARNED_CONNECTIONS: &str = r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "OPENAI_KEY" }
"#;

fn learned_scope() -> crate::config::history::Scope {
    crate::config::history::Scope {
        cwd: PathBuf::from("/code/project"),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
    }
}

fn learned_selection(connection: &str, model: &str) -> ModelSelection {
    ModelSelection {
        connection: connection.to_string(),
        // An observation stores only the identity; the provider is the
        // constructor's required field and is not what is under test.
        provider: crate::record::log::Provider::Anthropic,
        model: model.to_string(),
    }
}

fn observed(
    at: i64,
    scope: &crate::config::history::Scope,
    main: (&str, &str),
    spotter: (&str, &str),
    triage: ObservationTriage,
) -> Observation {
    Observation::new(
        at,
        scope,
        &learned_selection(main.0, main.1),
        &learned_selection(spotter.0, spotter.1),
        triage,
    )
}

fn shared_triage() -> ObservationTriage {
    ObservationTriage::Shared
}

fn separate_triage(connection: &str, model: &str) -> ObservationTriage {
    ObservationTriage::Separate {
        connection: connection.to_string(),
        model: model.to_string(),
    }
}

/// One usable launch seeds the main suggestion, and it stands ahead of the
/// legacy pick table — both are reported as `History`, so the model proves
/// which one won.
#[test]
fn a_learned_main_beats_the_legacy_history_pick() {
    let (registry, store, scope, _dir) = historied(LEARNED_CONNECTIONS);
    let now = crate::config::history::now();
    store.record(&crate::config::history::Pick {
        at: now,
        cwd: "/code/elsewhere".to_string(),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
        connection: "main".to_string(),
        provider: "anthropic".to_string(),
        model: "legacy-model".to_string(),
    });
    let rows = vec![observed(
        now,
        &scope,
        ("main", "learned-model"),
        ("main", "claude-haiku-4-5"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, now);
    let resolved = registry.resolve_options_ranked(
        &SessionOptions::default(),
        None,
        Some((&store, &scope)),
        Some(&ranking),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("learned-model".to_string())
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::History)
    );
}

/// An explicit request stands outside the learned ordering and still wins.
#[test]
fn an_explicit_main_beats_the_learned_ranking() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "learned-model"),
        ("main", "claude-haiku-4-5"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "explicit-model"})),
        None,
        None,
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("explicit-model".to_string())
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::Request)
    );
}

/// A learned winner on a connection this host does not have is skipped, not
/// refused: the next usable outcome wins.
#[test]
fn an_unusable_learned_winner_is_skipped() {
    let scope = learned_scope();
    let rows = vec![
        observed(
            LEARNED_NOW,
            &scope,
            ("retired", "old-model"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("retired", "old-model"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "usable-model"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("usable-model".to_string())
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::History)
    );
}

/// When no learned outcome is usable, the unchanged history fallback applies.
#[test]
fn an_all_unusable_ranking_leaves_the_history_fallback_unchanged() {
    let (registry, store, scope, _dir) = historied(LEARNED_CONNECTIONS);
    let now = crate::config::history::now();
    store.record(&crate::config::history::Pick {
        at: now,
        cwd: "/code/elsewhere".to_string(),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
        connection: "main".to_string(),
        provider: "anthropic".to_string(),
        model: "legacy-model".to_string(),
    });
    let rows = vec![observed(
        now,
        &scope,
        ("retired", "old-model"),
        ("retired", "old-model"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, now);
    let resolved = registry.resolve_options_ranked(
        &SessionOptions::default(),
        None,
        Some((&store, &scope)),
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("legacy-model".to_string())
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::History)
    );
}

/// A top-score tie prefers today's fallback, even when its identity would lose
/// the stable identity order.
#[test]
fn a_top_score_tie_prefers_the_legacy_fallback() {
    let (registry, store, scope, _dir) = historied(LEARNED_CONNECTIONS);
    let now = crate::config::history::now();
    store.record(&crate::config::history::Pick {
        at: now,
        cwd: "/code/elsewhere".to_string(),
        config_key: crate::config::history::BUILTIN_CONFIG_KEY.to_string(),
        connection: "main".to_string(),
        provider: "anthropic".to_string(),
        model: "zzz-fallback".to_string(),
    });
    let rows = vec![
        observed(
            now,
            &scope,
            ("main", "aaa-other"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
        observed(
            now,
            &scope,
            ("main", "zzz-fallback"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, now);
    let resolved = registry.resolve_options_ranked(
        &SessionOptions::default(),
        None,
        Some((&store, &scope)),
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("zzz-fallback".to_string())
    );
}

/// Without a fallback to prefer, equal scores break by stable outcome
/// identity.
#[test]
fn a_top_score_tie_without_a_fallback_uses_identity_order() {
    let scope = learned_scope();
    let rows = vec![
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "zulu-model"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "alpha-model"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.main.value.map(|s| s.model),
        Some("alpha-model".to_string())
    );
}

/// The secondary roles rank conditionally on the main that resolved: two
/// mains with different learned spotters keep them apart.
#[test]
fn a_learned_spotter_is_conditioned_on_the_resolved_main() {
    let scope = learned_scope();
    let rows = vec![
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            ("other", "a-spotter"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            ("other", "a-spotter"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-b"),
            ("other", "b-spotter"),
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-b"})),
        None,
        None,
        Some(&ranking),
    );
    let spotter = resolved.effective.spotter.value.expect("a learned spotter");
    assert_eq!(spotter.connection, "other");
    assert_eq!(spotter.model, "b-spotter");
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::History)
    );
}

/// A learned spotter is ahead of `[defaults].spotter`.
#[test]
fn a_learned_spotter_beats_the_configured_default() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("other", "learned-spotter"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(
        r#"
[defaults]
spotter = "other/configured-spotter"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
    )
    .resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        Some(&ranking),
    );
    let spotter = resolved.effective.spotter.value.expect("a learned spotter");
    assert_eq!(spotter.connection, "other");
    assert_eq!(spotter.model, "learned-spotter");
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::History)
    );
}

/// With no ranking at all, resolution is exactly the configured fallback's.
#[test]
fn no_ranking_leaves_the_configured_spotter_unchanged() {
    let resolved = registry(
        r#"
[defaults]
spotter = "other/configured-spotter"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
    )
    .resolve_options(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
    );
    let spotter = resolved
        .effective
        .spotter
        .value
        .expect("a configured spotter");
    assert_eq!(spotter.connection, "other");
    assert_eq!(spotter.model, "configured-spotter");
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::UserDefault)
    );
}

/// Resolve a spotter ranking where `aaa-learned` and `fallback` tie at one
/// launch each: the ordinary fallback must win over the identity order, and
/// the fallback that is used must not surface an issue. `config` supplies the
/// fallback — configured through `[defaults].spotter`, or automatic through
/// the main connection's `spotter-model` — so both policies share one
/// observation fixture.
fn tied_spotter_prefers(config: &str, fallback: (&str, &str)) {
    let scope = learned_scope();
    let rows = vec![
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            ("main", "aaa-learned"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            fallback,
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(config).resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        Some(&ranking),
    );
    let spotter = resolved
        .effective
        .spotter
        .value
        .expect("a resolved spotter");
    assert_eq!(spotter.connection, fallback.0);
    assert_eq!(spotter.model, fallback.1);
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::History)
    );
    assert!(
        resolved.issues.is_empty(),
        "a used fallback emits no issue: {:?}",
        resolved.issues
    );
}

/// A tied learned spotter prefers the configured ordinary fallback, even when
/// the other tied outcome sorts first.
#[test]
fn a_tied_learned_spotter_prefers_the_configured_fallback() {
    tied_spotter_prefers(
        r#"
[defaults]
spotter = "other/zzz-configured"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
        ("other", "zzz-configured"),
    );
}

/// A tied learned spotter also prefers an automatic fallback — here the main
/// connection's own `spotter-model`.
#[test]
fn a_tied_learned_spotter_prefers_the_automatic_fallback() {
    tied_spotter_prefers(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
spotter-model = "zzz-auto"
"#,
        ("main", "zzz-auto"),
    );
}

/// A usable learned spotter answers before the ordinary fallback is consulted,
/// so an unavailable configured default contributes no issue.
#[test]
fn a_usable_learned_spotter_suppresses_an_unavailable_configured_default() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("main", "learned-spotter"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(
        r#"
[defaults]
spotter = "other/configured-spotter"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.other]
provider = "anthropic"
auth = { kind = "env", key = "ABSENT_KEY" }
"#,
    )
    .resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        Some(&ranking),
    );
    let spotter = resolved.effective.spotter.value.expect("a learned spotter");
    assert_eq!(spotter.connection, "main");
    assert_eq!(spotter.model, "learned-spotter");
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::History)
    );
    assert!(
        resolved.issues.is_empty(),
        "the unused fallback's issue is suppressed: {:?}",
        resolved.issues
    );
}

/// Learned shared triage is history's answer, not the shared-main fallback:
/// the source tells a client which reason for `shared` applies.
#[test]
fn a_learned_shared_triage_reports_history() {
    let scope = learned_scope();
    let rows = vec![
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
        observed(
            LEARNED_NOW,
            &scope,
            ("main", "model-a"),
            ("main", "claude-haiku-4-5"),
            shared_triage(),
        ),
    ];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::History)
    );
}

/// A learned separate triage resolves to its own client and prepares to the
/// same selection preview reported.
#[test]
fn a_learned_separate_triage_resolves_and_prepares() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("main", "claude-haiku-4-5"),
        separate_triage("other", "triage-model"),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let registry = registry(LEARNED_CONNECTIONS);
    let resolved = registry.resolve_options_ranked(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        Some(&ranking),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::History)
    );
    let (selection, auto_choice) = match resolved.effective.triage.value.clone() {
        Some(EffectiveTriage::Separate {
            selection,
            auto_choice,
        }) => (selection, auto_choice),
        other => panic!("expected a learned separate triage, got {other:?}"),
    };
    assert_eq!(selection.connection, "other");
    assert_eq!(selection.model, "triage-model");
    assert!(
        !auto_choice,
        "a learned separate client is not an auto choice"
    );
    let previewed = resolved.effective.clone();
    let prepared = registry.prepare(resolved).expect("learned selections boot");
    assert_eq!(Some(prepared.main().0.clone()), previewed.main.value);
    assert_eq!(Some(prepared.spotter().0.clone()), previewed.spotter.value);
    assert_eq!(
        prepared
            .triage()
            .map(|(selection, _, _)| (*selection).clone()),
        Some(selection)
    );
}

/// An explicit Shared overrides a learned separate choice and stays a request.
#[test]
fn an_explicit_shared_triage_beats_a_learned_separate_one() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("main", "claude-haiku-4-5"),
        separate_triage("other", "triage-model"),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_ranked(
        &options(serde_json::json!({
            "connection": "main",
            "model": "model-a",
            "triage": {"mode": "shared"},
        })),
        None,
        None,
        Some(&ranking),
    );
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::Request)
    );
}

// --- Preview pins from a creation (docs/control-api.md) ---

fn pin(connection: &str, model: &str) -> ModelPin {
    ModelPin {
        connection: connection.to_string(),
        model: model.to_string(),
    }
}

/// A pinned main is the choice a form displayed, so it stands ahead of a
/// learned default and reports its own provenance.
#[test]
fn a_pinned_main_beats_the_learned_ranking() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "learned-model"),
        ("main", "spotter-model"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let pins = PreviewPins {
        main: Some(pin("other", "pinned-model")),
        ..Default::default()
    };
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_with_pins(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    let main = resolved.effective.main.value.expect("a pinned main");
    assert_eq!(
        (main.connection.as_str(), main.model.as_str()),
        ("other", "pinned-model")
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::Preview)
    );
}

/// An explicit edit wins for its own role and leaves the other pins standing.
#[test]
fn an_explicit_role_wins_over_its_pin() {
    let pins = PreviewPins {
        main: Some(pin("other", "pinned-model")),
        spotter: Some(pin("main", "pinned-spotter")),
        triage: Some(TriagePin::Shared),
    };
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_with_pins(
        &options(serde_json::json!({"connection": "main", "model": "explicit-model"})),
        None,
        None,
        None,
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved
            .effective
            .main
            .value
            .map(|selection| selection.model),
        Some("explicit-model".to_string())
    );
    assert_eq!(
        resolved.effective.main.source,
        Some(SelectionSource::Request)
    );
    assert_eq!(
        resolved
            .effective
            .spotter
            .value
            .map(|selection| selection.model),
        Some("pinned-spotter".to_string())
    );
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::Preview)
    );
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::Preview)
    );
}

/// A spotter pin stands ahead of the learned and ordinary fallbacks.
#[test]
fn a_pinned_spotter_beats_the_learned_ranking() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("main", "learned-spotter"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let pins = PreviewPins {
        spotter: Some(pin("other", "pinned-spotter")),
        ..Default::default()
    };
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_with_pins(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    let spotter = resolved.effective.spotter.value.expect("a pinned spotter");
    assert_eq!(
        (spotter.connection.as_str(), spotter.model.as_str()),
        ("other", "pinned-spotter")
    );
    assert_eq!(
        resolved.effective.spotter.source,
        Some(SelectionSource::Preview)
    );
}

/// A shared pin is shared even when main moved to another client: the two
/// triage modes are not inferred from identity.
#[test]
fn a_pinned_shared_triage_stays_shared() {
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "model-a"),
        ("main", "spotter-model"),
        separate_triage("other", "triage-model"),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let pins = PreviewPins {
        main: Some(pin("other", "pinned-model")),
        triage: Some(TriagePin::Shared),
        ..Default::default()
    };
    let registry = registry(LEARNED_CONNECTIONS);
    let resolved = registry.resolve_options_with_pins(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved.effective.triage.value,
        Some(EffectiveTriage::Shared)
    );
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::Preview)
    );
    assert!(
        registry
            .prepare(resolved)
            .expect("the pinned choices boot")
            .triage()
            .is_none(),
        "shared prepares with no triage client"
    );
}

/// A separate pin that names the main client remains separate in the prepared
/// session.
#[test]
fn a_pinned_separate_triage_naming_main_stays_separate() {
    let pins = PreviewPins {
        triage: Some(TriagePin::Separate {
            connection: "main".to_string(),
            model: "model-a".to_string(),
            auto_choice: false,
        }),
        ..Default::default()
    };
    let registry = registry(LEARNED_CONNECTIONS);
    let resolved = registry.resolve_options_with_pins(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        None,
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved.effective.triage.source,
        Some(SelectionSource::Preview)
    );
    assert!(
        matches!(
            &resolved.effective.triage.value,
            Some(EffectiveTriage::Separate {
                selection,
                auto_choice: false,
            }) if selection.connection == "main" && selection.model == "model-a"
        ),
        "a separate pin naming main is still separate"
    );
    let prepared = registry.prepare(resolved).expect("the pinned choices boot");
    let identity = prepared.identity();
    assert!(!identity.triage.shared);
    assert_eq!(identity.triage.selection.model, "model-a");
}

/// A separate pin keeps the preview's `auto_choice`, because it changes the
/// triage request (`tool_choice`), not just the identity.
#[test]
fn a_pinned_separate_triage_keeps_auto_choice() {
    let pins = PreviewPins {
        triage: Some(TriagePin::Separate {
            connection: "main".to_string(),
            model: "model-a".to_string(),
            auto_choice: true,
        }),
        ..Default::default()
    };
    let registry = registry(LEARNED_CONNECTIONS);
    let resolved = registry.resolve_options_with_pins(
        &options(serde_json::json!({"connection": "main", "model": "model-a"})),
        None,
        None,
        None,
        Some(&pins),
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    let prepared = registry.prepare(resolved).expect("the pinned choices boot");
    let (_, _, triage) = prepared.triage().expect("a separate triage");
    assert!(triage.auto_choice);
}

/// A pin that no longer validates fails like an explicit choice: its own issue,
/// no value, and no silent fallback to the learned ranking.
#[test]
fn an_unavailable_pin_fails_like_an_explicit_choice() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.gone]
provider = "anthropic"
auth = { kind = "env", key = "ABSENT_KEY" }
"#,
    );
    let scope = learned_scope();
    let rows = vec![observed(
        LEARNED_NOW,
        &scope,
        ("main", "learned-model"),
        ("main", "spotter-model"),
        shared_triage(),
    )];
    let ranking = Ranking::new(&rows, &scope, LEARNED_NOW);
    let pins = PreviewPins {
        main: Some(pin("gone", "pinned-model")),
        ..Default::default()
    };
    let resolved = registry.resolve_options_with_pins(
        &SessionOptions::default(),
        None,
        None,
        Some(&ranking),
        Some(&pins),
    );
    assert_eq!(
        codes(&resolved),
        vec![("model", IssueCode::UnavailableConnection)],
        "the stale pin is the only refusal; nothing falls back"
    );
    assert_eq!(resolved.effective.main.value, None);
    assert_eq!(resolved.effective.main.source, None);
    assert!(
        registry.prepare(resolved).is_err(),
        "creation refuses the stale pin"
    );
}

/// A pinned model with no name is the same `Required` issue an explicit edit
/// with that shape gets, not a fallback.
#[test]
fn an_empty_pinned_model_is_required() {
    let pins = PreviewPins {
        main: Some(pin("main", "")),
        ..Default::default()
    };
    let resolved = registry(LEARNED_CONNECTIONS).resolve_options_with_pins(
        &SessionOptions::default(),
        None,
        None,
        None,
        Some(&pins),
    );
    assert_eq!(codes(&resolved), vec![("model", IssueCode::Required)]);
    assert_eq!(resolved.effective.main.value, None);
}
