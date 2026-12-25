use super::*;
use crate::config::Config;

#[test]
fn the_namespace_serves_definition_references_and_rename() {
    assert_eq!(
        wire_names().collect::<Vec<_>>(),
        ["lsp__definition", "lsp__references", "lsp__rename"]
    );
}

/// Off unless an entry enables the namespace or one of its tools, so a session that did not
/// ask binds nothing and starts no server.
#[test]
fn the_tools_are_mounted_only_when_the_config_enables_them() {
    let role = |text: &str| Config::from_toml(text).unwrap();
    assert!(!enabled(&role("")));
    assert!(!enabled(&role("[tools]\nefference = { enabled = true }\n")));
    assert!(enabled(&role("[tools]\nlsp = { enabled = true }\n")));
    assert!(enabled(&role(
        "[tools]\n\"lsp.references\" = { enabled = true }\n"
    )));
    assert!(!enabled(&role(
        "[tools]\nlsp = { enabled = true }\n\"lsp.definition\" = { enabled = false }\n\
         \"lsp.references\" = { enabled = false }\n\"lsp.rename\" = { enabled = false }\n"
    )));
}

/// What the tools advertise is read where no repository exists, so it names no path in one.
/// An example's arguments are a caller's project, not a citation (`within: "src/agent"`), so
/// they are left out.
#[test]
fn advertised_tools_name_no_repository_path() {
    fn without_examples(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("examples");
                map.values_mut().for_each(without_examples);
            }
            Value::Array(items) => items.iter_mut().for_each(without_examples),
            _ => {}
        }
    }
    let paths = regex::Regex::new(r"\b(docs|backlog|journal|process|src)/[\w./-]+").unwrap();
    let mut tools = serde_json::to_value(<Tools as AsToolsList>::tools_list()).unwrap();
    without_examples(&mut tools);
    let advertised = tools.to_string();
    if let Some(found) = paths.find(&advertised) {
        panic!(
            "the lsp tools name the repository path {:?}: {}",
            found.as_str(),
            &advertised[found.start().saturating_sub(120)..found.end()]
        );
    }
}

/// A directory with no project in it lays out no server, so binding starts nothing and a
/// query answers at once with what is missing. The mount, the namespace and the dispatch are
/// efference's; what a server answers is structural's to test.
#[tokio::test]
async fn a_bound_session_mounts_the_tools_and_answers_without_a_server() {
    let dir = std::env::temp_dir().join(format!("eff-lsp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let servers = language_servers();

    let lsp = Lsp::bind(
        Arc::clone(&servers),
        "s1",
        dir.clone(),
        std::env::vars_os().collect(),
    )
    .await
    .unwrap();
    let mut toolbox = Toolbox::bash_and_mcps(dir.clone(), None).unwrap();
    toolbox.mount_lsp(lsp);

    let names = toolbox.names();
    let mounted: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| name.starts_with("lsp__"))
        .collect();
    assert_eq!(mounted, wire_names().collect::<Vec<_>>());
    let bytes = || {
        let definitions = toolbox.definitions();
        let recorded: Vec<Value> = definitions.iter().map(ToolDefinition::recorded).collect();
        serde_json::to_string(&recorded).unwrap()
    };
    assert_eq!(bytes(), bytes());
    let entry = toolbox.tool_entry("lsp__definition").expect("mounted");
    assert_eq!(entry.name, "lsp__definition");
    assert!(entry.input_schema["properties"]["intent"].is_object());

    let call = ToolCall::new(
        "lsp__definition",
        "c1",
        serde_json::json!({ "symbol": "main", "intent": "find main" }),
    );
    let Outcome::Done(result) = toolbox
        .run(
            &call,
            std::future::pending(),
            crate::platform::children::unowned_spawn,
            |_| {},
            |_| {},
        )
        .await
    else {
        panic!("an lsp call does not detach");
    };
    let text = &result.content;
    assert!(!text.contains("invalid input"), "{text}");
    assert!(!text.contains("unknown tool"), "{text}");

    drop(toolbox);
    tokio::time::timeout(std::time::Duration::from_secs(30), shut_down(servers))
        .await
        .expect("nothing was running, so stopping is prompt");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A kill abandons a call still waiting, with an error result that pairs its `tool_use`.
#[tokio::test]
async fn a_kill_abandons_the_call() {
    let dir = std::env::temp_dir().join(format!("eff-lsp-kill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lsp = Lsp::bind(
        language_servers(),
        "s1",
        dir.clone(),
        std::env::vars_os().collect(),
    )
    .await
    .unwrap();
    let call = ToolCall::new(
        "lsp__references",
        "c1",
        serde_json::json!({ "symbol": "x" }),
    );
    let result = lsp.run(&call, async { Interrupt::Kill }).await;
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("cancelled by the operator"),
        "{}",
        result.content
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The servers stop when the shutdown begins, not before, and the shutdown completes only
/// after they have (docs/tools.md).
#[tokio::test]
async fn the_servers_stop_when_the_shutdown_begins_and_hold_its_completion() {
    let swansong = trillium_tokio::Swansong::new();
    let servers = language_servers();
    stop_on_shutdown(&swansong, Arc::clone(&servers));
    tokio::task::yield_now().await;
    assert!(
        !servers.is_shutting_down(),
        "nothing stops before the shutdown"
    );
    assert_eq!(swansong.guard_count(), 1, "the stop holds the completion");
    tokio::time::timeout(std::time::Duration::from_secs(30), swansong.shut_down())
        .await
        .expect("nothing was running, so stopping is prompt");
    assert!(
        servers.is_shutting_down(),
        "the stop ran before the shutdown completed"
    );
}

/// A project's own `structural.toml` patterns are kept, and efference's session directories
/// are added after them, unanchored so a session dir below the project root matches too.
#[test]
fn the_workspace_config_adds_the_session_base_to_the_projects_own_patterns() {
    let dir = crate::platform::testing::temp_dir("lsp-workspace-config");
    let bare = workspace_config(dir.path()).unwrap();
    assert_eq!(bare.ignore, [".efference/"]);

    std::fs::write(
        dir.path().join("structural.toml"),
        "ignore = [\"/fixtures/large/\"]\n",
    )
    .unwrap();
    let configured = workspace_config(dir.path()).unwrap();
    assert_eq!(configured.ignore, ["/fixtures/large/", ".efference/"]);
}

#[cfg(unix)]
#[tokio::test]
async fn lsp_starts_server_with_session_environment() {
    use crate::config::env_table::{EnvEntry, EnvPolicy, EnvSnapshot, ResolvedValue, Resolver};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all("tmp").unwrap();
    let dir = tempfile::Builder::new()
        .prefix("lsp-env-")
        .tempdir_in("tmp")
        .unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let server = bin.join("snapshot-lsp");
    let marker = root.join("started");
    std::fs::write(
        &server,
        format!(
            "#!/bin/sh\nprintf '%s|%s' \"$SESSION_INJECTED\" \"${{HOST_CREDENTIAL-unset}}\" > '{}'\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("structural.toml"), "[servers.rust-analyzer]\ndisabled = true\n[servers.snapshot]\ncommand = [\"snapshot-lsp\"]\nlanguages = [\"rust\"]\n").unwrap();
    let entries: BTreeMap<_, _> = [(
        "SESSION_INJECTED".to_string(),
        EnvEntry {
            value: Some("injected".into()),
            ..Default::default()
        },
    )]
    .into();
    let base = EnvSnapshot::new(
        [
            ("PATH".into(), bin.to_string_lossy().into_owned()),
            ("HOST_CREDENTIAL".into(), "secret".into()),
        ]
        .into(),
    )
    .unwrap();
    let policy = EnvPolicy::build_session(
        &entries,
        &["HOST_CREDENTIAL".into()],
        base,
        &[ResolvedValue {
            name: "SESSION_INJECTED".into(),
            value: "injected".into(),
            secret: false,
        }],
        Arc::new(Resolver::default()),
    )
    .policy;
    let environment = session_environment(&policy);
    assert_eq!(
        environment
            .get(std::ffi::OsStr::new("SESSION_INJECTED"))
            .unwrap(),
        "injected"
    );
    assert!(!environment.contains_key(std::ffi::OsStr::new("HOST_CREDENTIAL")));
    let servers = language_servers();
    let lsp = Lsp::bind(Arc::clone(&servers), "env-test", root, environment)
        .await
        .unwrap();
    crate::session::testing::until(
        "language server starts with the session environment",
        Vec::new,
        Some(std::time::Duration::from_millis(20)),
        || std::fs::read_to_string(&marker).is_ok_and(|contents| contents == "injected|unset"),
        || format!("server marker: {:?}", std::fs::read_to_string(&marker)),
    )
    .await;
    drop(lsp);
    shut_down(servers).await;
}
