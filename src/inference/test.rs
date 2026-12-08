use super::*;
use crate::config::user_config::InferenceConfig;

fn environment(values: &[(&str, &str)]) -> EnvSnapshot {
    EnvSnapshot::new(
        values
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
    )
    .unwrap()
}

fn registry(toml: &str, environment: &EnvSnapshot) -> InferenceRegistry {
    registry_with_secrets(toml, environment, &Arc::new(Secrets::in_memory()))
}

/// The same, against a store a test has already put something in.
fn registry_with_secrets(
    toml: &str,
    environment: &EnvSnapshot,
    secrets: &Arc<Secrets>,
) -> InferenceRegistry {
    let config = InferenceConfig::from_toml(toml).unwrap();
    InferenceRegistry::from_config(config, Path::new("/host"), environment, secrets).unwrap()
}

#[test]
fn qualified_roles_can_use_two_accounts_of_one_provider() {
    let registry = registry(
        r#"
[defaults]
spotter = "personal/anthropic/cheap"

[connections.work]
provider = "openrouter"
auth = { kind = "env", key = "WORK_KEY" }

[connections.personal]
provider = "openrouter"
auth = { kind = "env", key = "PERSONAL_KEY" }
"#,
        &environment(&[
            ("WORK_KEY", "work-secret"),
            ("PERSONAL_KEY", "personal-secret"),
        ]),
    );

    let selected = registry
        .resolve(Some("work/anthropic/main"), None, None)
        .unwrap();
    assert_eq!(selected.main().0.connection, "work");
    assert_eq!(selected.main().0.model, "anthropic/main");
    assert_eq!(selected.spotter().0.connection, "personal");
    assert_eq!(selected.spotter().0.model, "anthropic/cheap");
    assert!(selected.triage().is_none());
}

#[test]
fn an_unqualified_model_is_refused_without_a_connection_prefix() {
    let registry = registry(
        r#"
[connections.router]
provider = "openrouter"
auth = { kind = "env", key = "ROUTER_KEY" }
"#,
        &environment(&[("ROUTER_KEY", "router-secret")]),
    );

    let error = match registry.resolve(Some("vendor/claude-sonnet-4-5"), None, None) {
        Ok(_) => panic!("unqualified model unexpectedly resolved"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("needs a connection prefix"), "{error}");
}

#[test]
fn unavailable_connection_does_not_poison_ready_connection() {
    let registry = registry(
        r#"
[connections.ready]
provider = "openrouter"
auth = { kind = "env", key = "READY_KEY" }

[connections.missing]
provider = "anthropic"
auth = { kind = "env", key = "MISSING_KEY" }
"#,
        &environment(&[("READY_KEY", "ready-secret")]),
    );

    assert!(registry.resolve(Some("ready/main"), None, None).is_ok());
    let error = match registry.resolve(Some("missing/claude"), None, None) {
        Ok(_) => panic!("missing connection unexpectedly resolved"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("missing"), "{error}");
    assert!(error.contains("MISSING_KEY"), "{error}");
}

/// One connection's endpoint, resolved the way that connection's roles are —
/// and each error includes guidance on what to do about it
/// (docs/transport.md). This is what a caller with a single connection in hand
/// reads, rather than inventing a role to resolve one.
#[test]
fn one_connection_resolves_to_its_endpoint_and_names_its_refusals() {
    let registry = registry(
        r#"
[connections.ready]
provider = "openai"
auth = { kind = "env", key = "READY_KEY" }

[connections.off]
provider = "openrouter"
auth = { kind = "env", key = "OFF_KEY" }
disabled = true

[connections.missing]
provider = "anthropic"
auth = { kind = "env", key = "MISSING_KEY" }
"#,
        &environment(&[("READY_KEY", "ready-secret"), ("OFF_KEY", "off-secret")]),
    );

    let (provider, endpoint) = registry.endpoint("ready").unwrap();
    assert_eq!(provider, Provider::OpenAI);
    assert_eq!(
        endpoint.url.as_deref(),
        Some("https://api.openai.com/v1/responses")
    );
    assert_eq!(endpoint.auth_value.get(), "Bearer ready-secret");

    // A name nobody configured lists the names that are, since the caller's
    // next move is to pick one.
    let unknown = registry.endpoint("nope").unwrap_err().to_string();
    assert!(unknown.contains("nope"), "{unknown}");
    assert!(
        unknown.contains("missing, off, ready"),
        "the configured names, sorted: {unknown}"
    );

    // A connection turned off in the configuration and one whose credential
    // would not load are different facts, and each names its own remedy.
    let disabled = registry.endpoint("off").unwrap_err().to_string();
    assert!(disabled.contains("disabled"), "{disabled}");
    let unusable = registry.endpoint("missing").unwrap_err().to_string();
    assert!(unusable.contains("MISSING_KEY"), "{unusable}");
}

/// A separate triage reads the text view (docs/triage.md), so a triage model of
/// another wire format than main's resolves for boot.
#[test]
fn own_triage_of_another_dialect_resolves() {
    let registry = registry(
        r#"
[connections.messages]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.responses]
provider = "openai"
auth = { kind = "env", key = "OPENAI_KEY" }
"#,
        &environment(&[
            ("ANTHROPIC_KEY", "anthropic-secret"),
            ("OPENAI_KEY", "openai-secret"),
        ]),
    );

    let inference = registry
        .resolve(
            Some("messages/claude"),
            None,
            Some(TriageChoice::separate(
                "responses/gpt-5.6".to_string(),
                false,
            )),
        )
        .expect("a cross-dialect triage resolves");
    let (selection, _, _) = inference.triage().expect("a separate triage");
    assert_eq!(selection.connection, "responses");
}

#[test]
fn an_env_hook_is_retained_as_the_operator_wrote_it() {
    let registry = registry(
        r#"
env_hook = ["/Users/jbr/.cargo/bin/nu", "-i", "-l", "-c", "direnv exec . /usr/bin/env -0"]

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );

    assert_eq!(
        registry.env_hook(),
        Some(
            [
                "/Users/jbr/.cargo/bin/nu".to_string(),
                "-i".to_string(),
                "-l".to_string(),
                "-c".to_string(),
                "direnv exec . /usr/bin/env -0".to_string(),
            ]
            .as_slice()
        ),
        "the argv is carried whole, including the shell arguments an operator had \
         to name themselves",
    );
}

#[test]
fn a_config_without_an_env_hook_reports_none() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );

    assert_eq!(registry.env_hook(), None);
}

#[test]
fn config_defaults_rejects_an_unknown_model_key() {
    let error = match InferenceConfig::from_toml(
        r#"
[defaults]
model = "main/claude"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    ) {
        Ok(_) => panic!("[defaults].model unexpectedly parsed"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("unknown field"), "{error}");
    let config = InferenceConfig::from_toml(
        r#"
[defaults]
spotter = "claude"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
    )
    .unwrap();
    let error = match InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &environment(&[("ANTHROPIC_KEY", "secret")]),
        &Arc::new(Secrets::in_memory()),
    ) {
        Ok(_) => panic!("unqualified default unexpectedly loaded"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("qualified"), "{error}");
}

/// A built-in provider name is always a connection prefix, configured or not:
/// `anthropic/…` on a host with no `anthropic` connection names the missing
/// connection rather than resolving without one.
#[test]
fn reserved_prefixes_name_connections_even_when_unconfigured() {
    let registry = registry(
        r#"
[connections.router]
provider = "openrouter"
auth = { kind = "env", key = "ROUTER_KEY" }
"#,
        &environment(&[("ROUTER_KEY", "router-secret")]),
    );
    let error = match registry.resolve(Some("anthropic/claude-sonnet-4-5"), None, None) {
        Ok(_) => panic!("reserved prefix unexpectedly resolved without a connection"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("\"anthropic\""), "{error}");
    assert!(error.contains("not configured"), "{error}");
    // Fully qualifying the configured connection always works.
    let selected = registry
        .resolve(Some("router/anthropic/claude-sonnet-4-5"), None, None)
        .unwrap();
    assert_eq!(selected.main().0.connection, "router");
    assert_eq!(selected.main().0.model, "anthropic/claude-sonnet-4-5");
    assert_eq!(selected.main().0.provider, Provider::OpenRouter);
}

/// A native id that is exactly a connection name must be written qualified; a
/// connection named with a slash is a config error.
#[test]
fn connection_name_collisions_and_slashes_are_rejected() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );
    let error = match registry.resolve(Some("main"), None, None) {
        Ok(_) => panic!("bare connection name unexpectedly resolved"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("no native model"), "{error}");

    let config = InferenceConfig::from_toml(
        r#"
[connections."a/b"]
provider = "anthropic"
auth = { kind = "env", key = "K" }
"#,
    )
    .unwrap();
    let error = match InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &environment(&[]),
        &Arc::new(Secrets::in_memory()),
    ) {
        Ok(_) => panic!("slashed connection name unexpectedly loaded"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("no '/'"), "{error}");
}

/// A disabled connection stays in the catalog but is never resolved, and a
/// [defaults] entry naming it fails at load, identical to naming a connection
/// that was never configured (docs/operating.md).
#[test]
fn a_disabled_connection_is_never_a_candidate() {
    let config = InferenceConfig::from_toml(
        r#"
[defaults]
spotter = "main/claude"

[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
disabled = true
"#,
    )
    .unwrap();
    let error = match InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &environment(&[("ANTHROPIC_KEY", "secret")]),
        &Arc::new(Secrets::in_memory()),
    ) {
        Ok(_) => panic!("[defaults].spotter naming a disabled connection unexpectedly loaded"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("\"main\""), "{error}");
    assert!(
        error.contains("is disabled"),
        "the operator turned it off; reporting it as unconfigured sends them looking \
         for a connection that is right there in the file: {error}"
    );
}

/// A disabled connection with no [defaults] naming it loads fine; resolving a
/// role against it explicitly still fails, by the ordinary unavailable-
/// credential path.
#[test]
fn a_disabled_connection_can_still_be_named_explicitly_and_fails_to_resolve() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
disabled = true
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );
    let error = match registry.resolve(Some("main/claude"), None, None) {
        Ok(_) => panic!("a disabled connection unexpectedly resolved"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("unavailable"), "{error}");
    assert!(error.contains("disabled"), "{error}");
}

/// Explicit triage is own-client mode even when it names the main model; only an
/// omitted triage (with no configured default) shares the main client.
#[test]
fn explicit_triage_on_the_main_model_is_its_own_client() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );
    let shared = registry.resolve(Some("main/claude"), None, None).unwrap();
    assert!(shared.triage().is_none());
    assert!(shared.identity().triage.shared);

    let own = registry
        .resolve(
            Some("main/claude"),
            None,
            Some(TriageChoice::separate("main/claude".to_string(), false)),
        )
        .unwrap();
    let (selection, _, options) = own.triage().unwrap();
    assert_eq!(selection.model, "claude");
    assert!(
        !options.thinking && options.effort.is_none(),
        "a live triage takes no reasoning from the request, whatever the request says"
    );
    assert!(!own.identity().triage.shared);
}

/// `codex-cache` reads the host's Codex CLI cache once, from the host's HOME;
/// an `env` credential on the Codex provider is unusable without an account id,
/// and says so as that connection's status rather than a load failure.
#[test]
fn codex_cache_loads_from_the_host_home_and_env_needs_an_account() {
    let root = std::env::temp_dir().join(format!("efference-inference-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home/.codex")).unwrap();
    std::fs::write(
        root.join("home/.codex/auth.json"),
        r#"{"tokens": {"access_token": "cached-token", "account_id": "acct"}}"#,
    )
    .unwrap();
    let registry = registry(
        r#"
[connections.codex]
provider = "openai-codex"
auth = { kind = "codex-cache" }

[connections.bare]
provider = "openai-codex"
auth = { kind = "env", key = "BARE_KEY" }
"#,
        &environment(&[
            ("HOME", root.join("home").to_str().unwrap()),
            ("BARE_KEY", "bare-token"),
        ]),
    );
    let selected = registry.resolve(Some("codex/gpt-5.6"), None, None).unwrap();
    let (_, endpoint) = selected.main();
    assert_eq!(endpoint.auth_value, "Bearer cached-token");
    assert_eq!(endpoint.auth_value.account().as_deref(), Some("acct"));
    let error = match registry.resolve(Some("bare/gpt-5.6"), None, None) {
        Ok(_) => panic!("codex env credential without an account unexpectedly resolved"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("account ID"), "{error}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// The role identity serializes the provider by its configured spelling and
/// repeats the main selection for a shared triage.
#[test]
fn identity_serializes_selections_by_name() {
    let registry = registry(
        r#"
[defaults]
spotter = "work/gpt-5.6-luna"

[connections.work]
provider = "openai"
auth = { kind = "env", key = "WORK_KEY" }
"#,
        &environment(&[("WORK_KEY", "work-secret")]),
    );
    let identity = registry
        .resolve(Some("work/gpt-5.6"), None, None)
        .unwrap()
        .identity();
    assert_eq!(
        serde_json::to_value(&identity).unwrap(),
        serde_json::json!({
            "main": {"connection": "work", "provider": "openai", "model": "gpt-5.6"},
            "spotter": {"connection": "work", "provider": "openai", "model": "gpt-5.6-luna"},
            "triage": {"shared": true, "connection": "work", "provider": "openai", "model": "gpt-5.6"},
        })
    );
}

/// A host does not start half-working (docs/operating.md): a configured
/// connection whose credential will not load is reported at launch, rather than
/// as a failure on every session that happens to touch that provider.
#[test]
fn a_connection_that_cannot_authenticate_is_reported_for_launch() {
    let registry = registry(
        r#"
[connections.working]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.broken]
provider = "openrouter"
auth = { kind = "env", key = "NEVER_SET" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );
    let unavailable = registry.unavailable();
    assert_eq!(
        unavailable.len(),
        1,
        "only the one that failed: {unavailable:?}"
    );
    assert_eq!(unavailable[0].0, "broken");
    assert!(unavailable[0].1.contains("NEVER_SET"), "{unavailable:?}");
}

/// A disabled connection is not a broken one: the operator said so, and saying
/// it is what lets a host start without that provider. Reporting it here would
/// make disabling useless, since disabling is the remedy being offered.
#[test]
fn a_disabled_connection_is_not_reported_as_unable_to_authenticate() {
    let registry = registry(
        r#"
[connections.working]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.off]
provider = "openrouter"
disabled = true
auth = { kind = "env", key = "NEVER_SET" }
"#,
        &environment(&[("ANTHROPIC_KEY", "secret")]),
    );
    assert!(
        registry.unavailable().is_empty(),
        "{:?}",
        registry.unavailable()
    );
}

/// `auth = { kind = "oauth" }` reads the grant efference stores for itself,
/// rather than the file Codex CLI keeps (docs/transport.md).
#[test]
fn an_oauth_connection_loads_the_stored_grant() {
    let secrets = Arc::new(Secrets::in_memory());
    let access = chatgpt::test_support::access_token("acct-7", "plus");
    chatgpt::test_support::store_grant(&secrets, "codex", &access);

    let registry = registry_with_secrets(
        r#"
[connections.codex]
provider = "openai-codex"
auth = { kind = "oauth" }
"#,
        &environment(&[]),
        &secrets,
    );
    assert!(
        registry.unavailable().is_empty(),
        "{:?}",
        registry.unavailable()
    );
}

/// With no grant stored the connection loads needing login rather than failing, so a
/// host starts (docs/transport.md): it is not reported as unable to authenticate, its
/// inventory row shows why it needs login and how to fix it, the host keeps it renewed,
/// and a session that selects it is refused with the typed reason.
#[test]
fn an_oauth_connection_without_a_grant_needs_login() {
    let registry = registry_with_secrets(
        r#"
[connections.codex]
provider = "openai-codex"
auth = { kind = "oauth" }
"#,
        &environment(&[]),
        &Arc::new(Secrets::in_memory()),
    );
    assert!(
        registry.unavailable().is_empty(),
        "{:?}",
        registry.unavailable()
    );
    let row = &registry.inventory()[0];
    assert!(row.available);
    let reason = &row.needs_login.as_ref().expect("needs login").reason;
    assert!(
        reason.contains("efference connection codex login"),
        "{reason}"
    );
    assert_eq!(
        registry
            .logins()
            .iter()
            .map(|login| login.name.as_str())
            .collect::<Vec<_>>(),
        ["codex"]
    );
    let Err(refused) = registry.resolve(Some("codex/gpt-5.6"), None, None) else {
        panic!("a role on a connection that needs login resolved");
    };
    let needs = refused
        .downcast_ref::<api::NeedsLogin>()
        .expect("typed as needing login");
    assert_eq!(needs.connection, "codex");
}

/// A stored record that does not parse is not a login problem: the connection is
/// unable to authenticate, and a host refuses to start over it.
#[test]
fn an_unreadable_oauth_grant_is_still_unavailable() {
    let secrets = Arc::new(Secrets::in_memory());
    secrets.set("oauth:codex", "{not json").unwrap();
    let registry = registry_with_secrets(
        r#"
[connections.codex]
provider = "openai-codex"
auth = { kind = "oauth" }
"#,
        &environment(&[]),
        &secrets,
    );
    let unavailable = registry.unavailable();
    assert_eq!(unavailable.len(), 1);
    assert!(unavailable[0].1.contains("oauth:codex"), "{unavailable:?}");
}

/// The kind names a mechanism; which issuer it means is the provider's to say,
/// and only the Codex backend has one today.
#[test]
fn oauth_on_a_provider_with_no_issuer_is_refused() {
    let registry = registry_with_secrets(
        r#"
[connections.other]
provider = "anthropic"
auth = { kind = "oauth" }
"#,
        &environment(&[]),
        &Arc::new(Secrets::in_memory()),
    );
    let unavailable = registry.unavailable();
    assert_eq!(unavailable.len(), 1);
    assert!(unavailable[0].1.contains("no issuer"), "{unavailable:?}");
}

/// An endpoint without a name in this build is a dialect plus a base URL. Both are
/// required, because neither has a default that would be safe to invent, and a
/// half-declared connection must not load and fail later at a request.
#[test]
fn a_described_connection_needs_a_dialect_and_a_base_url() {
    let declare = |body: &str| {
        let config = InferenceConfig::from_toml(&format!(
            r#"
[connections.meta]
auth = {{ kind = "env", key = "META_KEY" }}
{body}
"#
        ))
        .unwrap();
        InferenceRegistry::from_config(
            config,
            Path::new("/host"),
            &environment(&[("META_KEY", "k")]),
            &Arc::new(Secrets::in_memory()),
        )
        .map(|registry| registry.inventory())
        .map_err(|error| error.to_string())
    };

    let inventory = declare(
        r#"dialect = "messages"
base-url = "https://api.example.com/v1""#,
    )
    .unwrap();
    assert_eq!(inventory.len(), 1);
    assert_eq!(
        inventory[0].provider,
        Provider::Custom(WireDialect::Messages)
    );
    assert!(inventory[0].available);

    // A System One endpoint is declared the same way, and loads as a connection
    // that can back the spotter only.
    let inventory = declare(
        r#"dialect = "systemone"
base-url = "https://api.example.com/v1/systemone""#,
    )
    .unwrap();
    assert_eq!(
        inventory[0].provider,
        Provider::Custom(WireDialect::SystemOne)
    );
    assert!(inventory[0].available);

    // Neither spelling: the message names both ways out rather than only the one
    // the reader happened to be closer to.
    let neither = declare("").unwrap_err();
    assert!(neither.contains("name a `provider`"), "{neither}");
    assert!(neither.contains("dialect"), "{neither}");

    let no_base = declare(r#"dialect = "responses""#).unwrap_err();
    assert!(no_base.contains("needs a `base-url`"), "{no_base}");

    let bad_dialect = declare(
        r#"dialect = "generate"
base-url = "https://api.example.com/v1""#,
    )
    .unwrap_err();
    assert!(bad_dialect.contains("generate"), "{bad_dialect}");

    // A base URL that is not a URL fails at load rather than at the first
    // request, where a relative path would read as a transport error.
    let bad_base = declare(
        r#"dialect = "messages"
base-url = "api.example.com/v1""#,
    )
    .unwrap_err();
    assert!(bad_base.contains("not an http(s) URL"), "{bad_base}");
}

/// Naming a provider and describing one are exclusive. A named provider derives
/// its own dialect and owns its URLs, so either key beside it would appear to say
/// something and not.
#[test]
fn naming_a_provider_and_describing_one_are_exclusive() {
    let declare = |body: &str| {
        let config = InferenceConfig::from_toml(&format!(
            r#"
[connections.direct]
provider = "anthropic"
auth = {{ kind = "env", key = "K" }}
{body}
"#
        ))
        .unwrap();
        InferenceRegistry::from_config(
            config,
            Path::new("/host"),
            &environment(&[("K", "k")]),
            &Arc::new(Secrets::in_memory()),
        )
        .map_or_else(|error| error.to_string(), |_| String::new())
    };
    let dialect = declare(r#"dialect = "messages""#);
    assert!(dialect.contains("derives its own dialect"), "{dialect}");
    let base = declare(r#"base-url = "https://api.example.com/v1""#);
    assert!(base.contains("takes no base-url"), "{base}");
}

/// Every connection's environment credential variable is included in the session, disabled
/// connections included, for its env table to strip (docs/env.md).
#[test]
fn a_session_carries_the_hosts_credential_variables() {
    let config = InferenceConfig::from_toml(
        r#"
[connections.work]
provider = "anthropic"
auth = { kind = "env", key = "WORK_KEY" }

[connections.idle]
provider = "openai"
auth = { kind = "env", key = "IDLE_KEY" }
disabled = true
"#,
    )
    .unwrap();
    let env = EnvSnapshot::new([("WORK_KEY".to_string(), "k".repeat(16))].into()).unwrap();
    let registry = InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &env,
        &Arc::new(Secrets::in_memory()),
    )
    .unwrap();
    let session = registry.resolve(Some("work/m"), None, None).unwrap();
    assert_eq!(
        session.credential_variables(),
        ["IDLE_KEY".to_string(), "WORK_KEY".to_string()]
    );
}

/// A `completions` connection's `body` and `output-cap-field` are included in its endpoint,
/// and are refused on any other dialect and for keys the encoder writes.
#[test]
fn request_options_load_on_a_completions_connection_only() {
    let load = |body: &str| {
        let config = InferenceConfig::from_toml(&format!(
            r#"
[connections.mistral]
auth = {{ kind = "env", key = "MISTRAL_KEY" }}
base-url = "https://api.mistral.ai/v1"
{body}
"#
        ))
        .unwrap();
        InferenceRegistry::from_config(
            config,
            Path::new("/host"),
            &environment(&[("MISTRAL_KEY", "k")]),
            &Arc::new(Secrets::in_memory()),
        )
        .map_err(|error| error.to_string())
    };

    let registry = load(
        r#"dialect = "completions"
output-cap-field = "max_completion_tokens"
body = { parallel_tool_calls = false, safe_prompt = true }"#,
    )
    .unwrap();
    let (_, endpoint) = registry.endpoint("mistral").unwrap();
    assert_eq!(
        endpoint.request.output_cap_field,
        crate::config::user_config::OutputCapField::MaxCompletionTokens
    );
    assert_eq!(
        endpoint.request.body.get("parallel_tool_calls"),
        Some(&serde_json::Value::Bool(false))
    );

    let elsewhere = load(
        r#"dialect = "responses"
body = { store = true }"#,
    )
    .err()
    .unwrap();
    assert!(elsewhere.contains("only on a"), "{elsewhere}");

    let encoder_key = load(
        r#"dialect = "completions"
body = { reasoning_effort = "high" }"#,
    )
    .err()
    .unwrap();
    assert!(encoder_key.contains("--effort"), "{encoder_key}");
}

/// A described connection may omit `auth`: it loads, sends no credential, and its
/// requests carry no auth header. A named provider may not.
#[test]
fn a_described_connection_without_auth_sends_no_credential() {
    let load = |text: &str| {
        let config = InferenceConfig::from_toml(text).unwrap();
        InferenceRegistry::from_config(
            config,
            Path::new("/host"),
            &environment(&[]),
            &Arc::new(Secrets::in_memory()),
        )
        .map_err(|error| error.to_string())
    };
    let registry = load(
        r#"
[connections.ollama]
dialect = "completions"
base-url = "http://localhost:11434/v1"
"#,
    )
    .unwrap();
    let (_, endpoint) = registry.endpoint("ollama").unwrap();
    assert!(!endpoint.sends_credential());
    assert_eq!(
        endpoint.url.as_deref(),
        Some("http://localhost:11434/v1/chat/completions")
    );

    let named = load(
        r#"
[connections.anthropic]
provider = "anthropic"
"#,
    )
    .err()
    .unwrap();
    assert!(named.contains("needs an `auth` line"), "{named}");
}

#[test]
fn session_header_is_validated_on_described_connections() {
    let load = |declaration: &str| {
        let config =
            InferenceConfig::from_toml(&format!("[connections.go]\n{declaration}\n")).unwrap();
        InferenceRegistry::from_config(
            config,
            Path::new("/host"),
            &environment(&[]),
            &Arc::new(Secrets::in_memory()),
        )
        .map_err(|e| e.to_string())
    };
    let registry = load("dialect = \"completions\"\nbase-url = \"https://example.com/v1\"\nsession-header = \"x-opencode-session\"").unwrap();
    assert_eq!(
        registry.endpoint("go").unwrap().1.session_header.as_deref(),
        Some("x-opencode-session")
    );
    for header in [
        "",
        "bad header",
        "Authorization",
        "Content-Length",
        "User-Agent",
    ] {
        let result = load(&format!(
            "dialect = \"completions\"\nbase-url = \"https://example.com/v1\"\nsession-header = {header:?}"
        ));
        assert!(result.is_err(), "{header:?}");
    }
    assert!(load("provider = \"openai\"\nsession-header = \"x-session\"").is_err());
}

/// Session cost visibility seeds from every role binding, not just the main one
/// (docs/transport.md): a spotter connection with a generation-cost surface makes the
/// session show a cost even when the main connection has none.
#[test]
fn an_accounting_spotter_seeds_cost_visibility_without_a_main_surface() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.router]
provider = "openrouter"
auth = { kind = "env", key = "ROUTER_KEY" }
"#,
        &environment(&[
            ("ANTHROPIC_KEY", "anthropic-secret"),
            ("ROUTER_KEY", "router-secret"),
        ]),
    );
    let inference = registry
        .resolve(
            Some("main/claude-sonnet-4-5"),
            Some("router/anthropic/haiku"),
            None,
        )
        .expect("the roles resolve");
    assert!(
        inference.has_accounting_surface(),
        "the spotter connection can price the requests it issues"
    );
}

/// A separate triage connection is another auxiliary binding, so its accounting
/// surface seeds visibility while a shared triage is covered by the main connection.
#[test]
fn a_separate_accounting_triage_seeds_cost_visibility() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }

[connections.router]
provider = "openrouter"
auth = { kind = "env", key = "ROUTER_KEY" }
"#,
        &environment(&[
            ("ANTHROPIC_KEY", "anthropic-secret"),
            ("ROUTER_KEY", "router-secret"),
        ]),
    );
    let inference = registry
        .resolve(
            Some("main/claude-sonnet-4-5"),
            Some("main/claude-haiku-4-5"),
            Some(TriageChoice::separate(
                "router/anthropic/haiku".to_string(),
                false,
            )),
        )
        .expect("the roles resolve");
    assert!(
        inference.has_accounting_surface(),
        "the separate triage connection can price the requests it issues"
    );
}

/// With no accounting surface anywhere, the session still shows no cost: the seed
/// is not merely "a session exists".
#[test]
fn an_all_anthropic_session_has_no_accounting_surface() {
    let registry = registry(
        r#"
[connections.main]
provider = "anthropic"
auth = { kind = "env", key = "ANTHROPIC_KEY" }
"#,
        &environment(&[("ANTHROPIC_KEY", "anthropic-secret")]),
    );
    let inference = registry
        .resolve(Some("main/claude-sonnet-4-5"), None, None)
        .expect("the roles resolve");
    assert!(!inference.has_accounting_surface());
}
