//! The host construction `serve` runs (serve.rs): startup installs the session-control
//! mount, so a hosted session's toolbox carries the `agents__*` verbs (docs/tools.md).

use super::*;

#[test]
fn startup_installs_the_session_control_mount() {
    let host = constructed_host(
        efference::inference::InferenceRegistry::empty(),
        efference::config::env_table::EnvSnapshot::default(),
    );
    let server = host
        .session_control_server("caller")
        .expect("startup installs the session-control mount");
    assert!(server.handles("agents__message"));
}
