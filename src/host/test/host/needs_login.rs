//! A ChatGPT connection that needs login, as the host reports it (docs/transport.md):
//! a host starts with no login stored, the connection's inventory row and the
//! `needs_login` topic of a session using it name it, a creation that selects it is
//! refused with its own code, and a login stored while the host runs clears it.

use super::*;
use crate::config::user_config::ModelSelection;
use crate::inference::{InferenceIdentity, TriageIdentity};
use crate::platform::secrets::Secrets;
use crate::record::log::Provider;

/// A registry whose `codex` connection is a ChatGPT login read from `secrets`.
pub(super) fn chatgpt_registry(secrets: &Arc<Secrets>) -> crate::inference::InferenceRegistry {
    let config = crate::config::user_config::InferenceConfig::from_toml(
        r#"
[connections.codex]
provider = "openai-codex"
auth = { kind = "oauth" }
"#,
    )
    .unwrap();
    crate::inference::InferenceRegistry::from_config(
        config,
        Path::new("/host"),
        &crate::config::env_table::EnvSnapshot::new(Default::default()).unwrap(),
        secrets,
    )
    .unwrap()
}

/// What the stored-nothing state reads as.
pub(super) const NOTHING_STORED: &str =
    "no ChatGPT login stored for \"codex\"; run `efference connection codex login` to log in";

/// The roles of a session that runs everything on `codex`.
pub(super) fn on_codex() -> InferenceIdentity {
    let selection = ModelSelection {
        connection: "codex".into(),
        provider: Provider::OpenAICodex,
        model: "gpt-5.6".into(),
    };
    InferenceIdentity {
        main: selection.clone(),
        spotter: selection.clone(),
        triage: TriageIdentity {
            shared: true,
            selection,
        },
    }
}

/// A creation that selects the connection is refused before anything is minted, with
/// the code a client offers the login from and the connection in `detail`; the
/// inventory row shows why the connection needs login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creating_a_session_on_it_answers_needs_login() {
    let roots = Roots::new();
    let host = Host::new(
        chatgpt_registry(&Arc::new(Secrets::in_memory())),
        baseline_env(),
    );
    let server = host_server(&host).await;

    let refused = server
        .post("/sessions")
        .with_json_body(&serde_json::json!({
            "cwd": roots.0.join("one"),
            "model": "codex/gpt-5.6",
        }))
        .await;
    refused.assert_status(409);
    let body = json(refused.body());
    assert_eq!(body["code"], "needs_login");
    assert_eq!(body["detail"], serde_json::json!({ "connection": "codex" }));
    assert_eq!(
        body["message"],
        format!("connection \"codex\" needs login: {NOTHING_STORED}")
    );
    assert!(host.ids().is_empty(), "nothing is minted");

    let inventory = server.get("/inference").await;
    inventory.assert_status(200);
    assert_eq!(
        json(inventory.body()),
        serde_json::json!({ "connections": [{
            "available": true,
            "name": "codex",
            "needs_login": { "reason": NOTHING_STORED },
            "provider": "openai-codex",
        }] })
    );
    host.swansong().shut_down().await;
}

/// A session using the connection publishes it on its `needs_login` topic. A login
/// stored while the host runs is adopted at the renewal task's next minute, and the
/// host touches the session, whose topic empties.
#[tokio::test(start_paused = true)]
async fn a_stored_login_clears_the_sessions_topic() {
    let secrets = Arc::new(Secrets::in_memory());
    let host = Host::new(chatgpt_registry(&secrets), baseline_env());
    host.keep_logins_renewed();
    let (cwd, _dir) = runtime::workdir("needs-login");
    let mut boot = runtime::boot(&cwd);
    boot.inference = Some(on_codex());
    host.adopt("one".into(), runtime::started(boot, host.swansong()).await)
        .unwrap();
    let session = host.session("one").unwrap();
    let mut updates = session.subscribe_state();
    let published = next_needs_login(&mut updates).await;
    assert_eq!(
        serde_json::from_str::<Value>(&published).unwrap(),
        serde_json::json!([{ "connection": "codex", "reason": NOTHING_STORED }]),
        "published as the session is adopted"
    );

    let token = crate::inference::chatgpt::test_support::access_token("acct-1", "plus");
    crate::inference::chatgpt::test_support::store_grant(&secrets, "codex", &token);
    let started = tokio::time::Instant::now();
    assert_eq!(next_needs_login(&mut updates).await, "[]");
    assert!(
        started.elapsed() <= Duration::from_secs(60),
        "within the minute's read"
    );
    assert!(host.inference.inventory()[0].needs_login.is_none());
    host.swansong().shut_down().await;
}

/// The next value the session publishes on its `needs_login` topic.
async fn next_needs_login(
    updates: &mut tokio::sync::broadcast::Receiver<crate::session::topics::StateUpdate>,
) -> String {
    let update = tokio::time::timeout(Duration::from_secs(5 * 60), async {
        loop {
            let update = updates.recv().await.unwrap();
            if update.topic == Topic::NeedsLogin {
                break update;
            }
        }
    })
    .await
    .expect("the topic moves");
    update.json.to_string()
}
