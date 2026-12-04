//! The forced-shutdown step: what it signals, how long it waits, and the real
//! two-signal path (docs/control-channel.md).

use super::*;
use crate::config::env_table::EnvSnapshot;
use crate::config::policy::Directories;
use crate::host::Host;
use crate::inference::InferenceRegistry;
use crate::platform::spawn::group_alive;
use crate::record::persist::Log;
use crate::session::{Session, SessionParts};
use crate::tools::Interrupt;
use crate::tools::bash::Bash;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Set only in the re-executed fixture process; the private channel is the
/// directory it names (process/testing.md).
const FIXTURE: &str = "EFFERENCE_SIGNAL_FIXTURE";

/// The child half's harness-qualified test name.
const CHILD_TEST: &str = "listeners::signals::test::second_signal_reexec_child";

fn test_host() -> Arc<Host> {
    Host::new(
        InferenceRegistry::empty(),
        EnvSnapshot::new(BTreeMap::new()).expect("an empty environment is valid"),
    )
}

fn test_session(host: &Arc<Host>) -> Arc<Session> {
    let cwd = std::env::current_dir().expect("a working directory");
    let (session, _turns) = Session::full(SessionParts {
        owned_children: Some(Arc::clone(host.owned_children())),
        ..SessionParts::new(Directories::at(&cwd), Log::in_memory())
    });
    session
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "timed out waiting for {what}");
}

/// A foreground call driven through the production [`Bash`] path, concluding its
/// own monitor entry when it ends, as the agent loop does.
#[allow(clippy::type_complexity)]
fn foreground_sleeper(session: Arc<Session>) -> (JoinHandle<()>, Arc<Mutex<Option<u64>>>) {
    let id = Arc::new(Mutex::new(None));
    let held = Arc::clone(&id);
    let task = tokio::spawn(async move {
        let _ = Bash::default()
            .run(
                &serde_json::json!({ "command": "sleep 300" }),
                std::future::pending::<Interrupt>(),
                |cmd| {
                    let (child, minted) =
                        session.begin_foreground(cmd, "sleep 300".into(), None)?;
                    *held.lock().unwrap() = Some(minted);
                    Ok(child)
                },
                |_| {},
            )
            .await;
        if let Some(minted) = held.lock().unwrap().take() {
            // `Bash::run` waited the owned child before it returned, which
            // removed the host registry record; this drops the monitor entry.
            session.conclude_foreground(minted);
        }
    });
    (task, id)
}

/// Foreground and background bash, both live, both killed by the forced phase,
/// both gone before the phase's shared window closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_phase_kills_foreground_and_background_groups() {
    let host = test_host();
    let session = test_session(&host);

    session
        .spawn_background("sleep 300".into(), None)
        .expect("background spawn");
    let (foreground, _id) = foreground_sleeper(Arc::clone(&session));
    until("both bash groups", || {
        host.owned_children().pgids().len() == 2
    })
    .await;

    let groups = host.owned_children().pgids();
    assert_eq!(groups.len(), 2);
    force_exit_phase(&host).await;

    // The phase gives both owners its window to reap, so by the time it returns a
    // group may already have left the registry. What must hold is that neither
    // `sleep 300` is running and nothing remains recorded.
    until("every bash group reaped", || {
        host.owned_children().pgids().is_empty()
    })
    .await;
    for pgid in &groups {
        assert!(!group_alive(*pgid), "group {pgid} still alive");
    }
    let _ = foreground.await;
}

/// The shared deadline, exercised with an injected stalled reap: a registration
/// whose owner never reports the wait. The phase must return at the bound rather
/// than waiting for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_phase_bounds_a_stalled_reap() {
    let host = test_host();
    let mut cmd = tokio::process::Command::new("bash");
    cmd.args(["-c", "sleep 300"])
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = crate::platform::children::OwnedChildren::spawn(host.owned_children(), &mut cmd)
        .expect("spawn");
    let pgid = host.owned_children().pgids()[0];

    let started = Instant::now();
    force_exit_phase(&host).await;
    let elapsed = started.elapsed();
    assert!(
        host.owned_children().signalled().contains(&pgid),
        "the stalled group was signalled"
    );
    assert!(
        elapsed >= crate::tools::lsp::REAP_BOUND,
        "the phase waited less than its bound: {elapsed:?}"
    );
    assert!(
        elapsed < crate::tools::lsp::REAP_BOUND + Duration::from_secs(1),
        "the phase waited past its bound: {elapsed:?}"
    );

    drop(child);
}

/// The child half of the cross-process test. Runs only under the fixture marker;
/// in the parent process it returns immediately.
#[test]
fn second_signal_reexec_child() {
    let Ok(dir) = std::env::var(FIXTURE) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let host = test_host();
        // The injected stalled completion: `shutting_down` resolves on the first
        // signal, but the host cannot complete, which is why the handler takes the
        // forced branch on the second signal (docs/control-channel.md).
        let _guard = host.swansong().guard();
        let _handler = handle(&host).expect("install signals");
        let session = test_session(&host);
        session
            .spawn_background("sleep 300".into(), None)
            .expect("background spawn");
        let pgid = host.owned_children().pgids()[0];
        let dir = Path::new(&dir);
        std::fs::write(dir.join("pgid"), pgid.to_string()).expect("write pgid");
        std::fs::write(dir.join("ready"), b"").expect("write ready");
        host.swansong().shutting_down().await;
        std::fs::write(dir.join("shutdown"), b"").expect("write shutdown");
        let _ = tokio::time::timeout(Duration::from_secs(20), std::future::pending::<()>()).await;
        panic!("the fixture host was not forced to exit");
    });
}

/// Two real SIGTERMs delivered to a disposable host process: the first starts
/// graceful shutdown (kept open by the held `Swansong` guard), the second kills
/// the bash group and exits with status 1.
#[test]
fn second_signal_kills_the_owned_group_across_a_real_host() {
    if std::env::var(FIXTURE).is_ok() {
        return;
    }
    let dir = tempfile::tempdir().expect("temp dir");
    let exe = std::env::current_exe().expect("test binary");
    let mut fixture = std::process::Command::new(exe);
    fixture
        .arg("--exact")
        .arg(CHILD_TEST)
        .arg("--nocapture")
        .env(FIXTURE, dir.path());
    let mut child = crate::platform::spawn::std(&mut fixture).expect("spawn fixture");
    let mut guard = KillOnDrop(Some(child.id()));

    // The fixture writes the group id, installs the handler, then announces it.
    let pgid: u32 = wait_for(dir.path(), "pgid", Duration::from_secs(30))
        .trim()
        .parse()
        .expect("pgid");
    wait_for(dir.path(), "ready", Duration::from_secs(30));
    assert!(group_alive(pgid), "the background group starts alive");

    terminate(child.id());
    wait_for(dir.path(), "shutdown", Duration::from_secs(30));
    assert!(
        group_alive(pgid),
        "the group is not killed by the first, graceful signal"
    );

    terminate(child.id());
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait().expect("wait for fixture") {
            Some(status) => break status,
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                panic!("the fixture did not exit after the second signal");
            }
        }
    };
    assert_eq!(status.code(), Some(1), "the forced exit status");
    guard.0 = None;

    let deadline = Instant::now() + Duration::from_secs(5);
    while group_alive(pgid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!group_alive(pgid), "the background group is gone");
}

/// Kills the fixture if the parent unwinds before it exits.
struct KillOnDrop(Option<u32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            terminate(pid);
        }
    }
}

#[allow(unsafe_code)]
fn terminate(pid: u32) {
    // SAFETY: only the disposable fixture process this test started is signalled,
    // never the runner (process/testing.md).
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

fn wait_for(dir: &Path, name: &str, timeout: Duration) -> String {
    let path = dir.join(name);
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(contents) = std::fs::read_to_string(&path) {
            return contents;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the fixture's {name}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
