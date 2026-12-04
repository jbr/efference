use super::*;

#[tokio::test]
async fn stdio_env_is_snapshot_then_stanza_with_root_removed_last() {
    let base = crate::config::env_table::EnvSnapshot::new(
        [
            ("IDENTITY".into(), "base".into()),
            ("KEPT".into(), "from-snapshot".into()),
        ]
        .into(),
    )
    .unwrap();
    let child_env = crate::config::env_table::ChildEnv::from_snapshot(base, vec![])
        .with_inject([("IDENTITY".into(), "table".into())].into());
    let stanza = [("IDENTITY".into(), "stanza".into())].into();
    let mut transport = StdioTransport::spawn(
        "/bin/sh",
        &[
            "-c".into(),
            "printf '%s|%s|%s\\n' \"$IDENTITY\" \"$KEPT\" \"${EFFERENCE_PROVIDER-unset}\"".into(),
        ],
        &stanza,
        &std::env::current_dir().unwrap(),
        &child_env,
        None,
    )
    .unwrap();
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.pipe.reader.read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(line, "stanza|from-snapshot|unset\n");
    assert!(transport._child.wait().await.unwrap().success());
}

/// A mounted stdio server is one of the groups the forced step kills. The
/// transport still holds its token here, so the phase's shared wait times out by
/// design; the test proves delivery from the registry and the group's
/// disappearance once the transport (kill_on_drop) is released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_shutdown_signals_the_server_group() {
    use std::sync::Arc;

    let host = crate::host::Host::new(
        crate::inference::InferenceRegistry::empty(),
        crate::config::env_table::EnvSnapshot::new(BTreeMap::new()).unwrap(),
    );
    let child_env = crate::config::env_table::ChildEnv::default();
    let transport = StdioTransport::spawn(
        "/bin/sh",
        &["-c".into(), "sleep 300".into()],
        &BTreeMap::new(),
        &std::env::current_dir().unwrap(),
        &child_env,
        Some(Arc::clone(host.owned_children())),
    )
    .unwrap();
    let pgid = host.owned_children().pgids()[0];

    crate::listeners::signals::force_exit_phase(&host).await;
    assert!(
        host.owned_children().signalled().contains(&pgid),
        "the stdio server's group was signalled"
    );

    drop(transport);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::platform::spawn::group_alive(pgid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !crate::platform::spawn::group_alive(pgid),
        "the server group is gone"
    );
}
