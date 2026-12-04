//! The agent verbs against a host, as accessed by `efference mcp` (docs/tools.md): the
//! overview of every session, an archive's cascade, and a creation the host cannot run.

use super::*;
use crate::clients::control_tools::{Archive, ClientExecutor, Control, Create, Executor, Status};
use crate::record::log::{Approval, ToolCall};
use mcplease::traits::Tool as _;
use mcplease::types::RequestContext;

mod follow;
mod notes;
mod rooms;
mod stream;
mod wait;

/// The host's socket stack at its root, as the MCP mount's host client.
async fn host_root(host: &Arc<Host>) -> ControlClient {
    host_root_behind(host, ()).await.0
}

/// [`host_root`] with `front` run first, and the swansong of the server it stands in
/// for, whose shutdown ends the streams it serves: what a test uses to make the host stop
/// answering.
async fn host_root_behind(
    host: &Arc<Host>,
    front: impl trillium::Handler,
) -> (ControlClient, Swansong) {
    let host = Arc::clone(host);
    let mut handler = (
        front,
        trillium::Init::new(move |info: trillium::Info| {
            let host = Arc::clone(&host);
            async move { info.with_shared_state(host) }
        }),
        handler(Transport::Socket { auth: None }, App::Host),
    );
    let context = trillium_testing::init(&mut handler).await;
    let server = context.swansong().clone();
    let client = ControlClient::with_connector(
        trillium_testing::ServerConnector::new(handler).with_context(context),
    );
    (client, server)
}

/// The MCP mount's tools over `host`: every call names its agent.
async fn mcp_over(host: &Arc<Host>) -> Control {
    Control::new(
        Executor::Client(ClientExecutor::over(host_root(host).await)),
        false,
    )
}

/// A host running `parent`, and `child`, which `parent` created, each loop idle.
async fn hosting_a_family(roots: &Roots) -> Arc<Host> {
    let host = Host::new(one_connection_registry(), baseline_env());
    for (id, created_by) in [("parent", None), ("child", Some("parent"))] {
        let session_dir = roots.0.join(".efference").join(id);
        std::fs::create_dir_all(&session_dir).expect("the session dir exists");
        host.adopt_with(
            id.into(),
            runtime::started(runtime::boot_in(&roots.0, &session_dir), host.swansong()).await,
            created_by.map(str::to_string),
            false,
        )
        .expect("the id is free in this test");
    }
    host
}

/// A host running `ids`, none created by another, each loop idle.
async fn hosting(roots: &Roots, ids: &[&str]) -> Arc<Host> {
    let host = Host::new(one_connection_registry(), baseline_env());
    for id in ids {
        let session_dir = roots.0.join(".efference").join(id);
        std::fs::create_dir_all(&session_dir).expect("the session dir exists");
        host.adopt(
            id.to_string(),
            runtime::started(runtime::boot_in(&roots.0, &session_dir), host.swansong()).await,
        )
        .expect("the id is free in this test");
    }
    host
}

/// The MCP mount's tools over `host`, and the executor they share, which a test watches
/// through as `create` does.
async fn mount(host: &Arc<Host>) -> (Control, ClientExecutor) {
    mount_over(host_root(host).await)
}

/// The MCP mount's tools over the host client `host`, and the executor they share.
fn mount_over(host: ControlClient) -> (Control, ClientExecutor) {
    let executor = ClientExecutor::over(host);
    let control = Control::new(Executor::Client(executor.clone()), false);
    (control, executor)
}
/// Which executor an archive runs through (docs/tools.md): the session's own
/// in-process toolbox, or the `efference mcp` mount over the host's routes.
#[derive(Clone, Copy, Debug)]
enum Over {
    /// The in-session `HostExecutor`, calling the host in process.
    Hosted,
    /// The mount's `ClientExecutor`, over `DELETE /sessions/:id`.
    Mounted,
}

impl Over {
    async fn control(self, host: &Arc<Host>) -> Control {
        match self {
            Self::Hosted => Control::new(Executor::host(host, "parent".into()), false),
            Self::Mounted => mcp_over(host).await,
        }
    }
}

/// `agents__archive(agent)` over `over`, from `parent` for the in-session path.
async fn archive_over(host: &Arc<Host>, over: Over, agent: &str) -> String {
    Archive {
        agent: agent.into(),
    }
    .execute(over.control(host).await, RequestContext::default())
    .await
    .unwrap()
}

/// Adopt `id` as a session working at `working`, created by `created_by`, with one
/// turn so an archive records it rather than discarding it.
async fn adopt_at(
    roots: &Roots,
    host: &Arc<Host>,
    id: &str,
    working: &Path,
    created_by: Option<&str>,
) {
    let mut boot = runtime::boot(&roots.0.join("one"));
    boot.paths = SessionPaths::new(
        crate::config::policy::Directories::new(roots.0.clone(), working.to_path_buf()),
        roots.0.join(".efference").join(id),
    )
    .unwrap();
    host.adopt_with(
        id.to_string(),
        runtime::started(boot, host.swansong()).await,
        created_by.map(str::to_string),
        false,
    )
    .expect("the id is free in this test");
    host.session(id)
        .unwrap()
        .append(1, Payload::User(vec![]))
        .unwrap();
}

/// `parent` and the `child` it created, the child working in a fresh worktree;
/// returns the worktree's path.
async fn family_in_worktree(roots: &Roots, host: &Arc<Host>) -> PathBuf {
    crate::host::worktree::testing::repository(&roots.0);
    let env = crate::config::env_table::ChildEnv::default();
    let added = crate::host::worktree::add(&roots.0, "child", &roots.0, &env).unwrap();
    adopt_at(roots, host, "parent", &roots.0, None).await;
    adopt_at(roots, host, "child", &added.path, Some("parent")).await;
    added.path
}

/// A bash call running `command`.
fn bash(call_id: &str, command: &str) -> ToolCall {
    ToolCall::new(
        crate::record::names::tools::BASH,
        call_id,
        serde_json::json!({ "command": command }),
    )
}

/// Hold `call` on `id` for a decision, logged first so it has a handle; returns the
/// handle's seq and the receiver the decision arrives on.
fn hold(host: &Host, id: &str, call: &ToolCall) -> (u64, oneshot::Receiver<Approval>) {
    let session = host.session(id).expect(id);
    let seq = session
        .append(
            1,
            Payload::assistant(crate::record::log::AssistantOutput::from_legacy_messages(
                vec![],
                vec![],
                vec![call.clone()],
            )),
        )
        .unwrap();
    session.set_phase(LoopPhase::Executing);
    (seq, session.register_pending(call, Default::default()))
}

/// With no agent, the MCP mount reads one line per session the host holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_overview_reads_every_session_on_the_host() {
    let roots = Roots::new();
    let host = hosting_a_family(&roots).await;
    let overview = Status {
        agent: Default::default(),
    }
    .execute(mcp_over(&host).await, RequestContext::default())
    .await
    .unwrap();
    assert_eq!(
        overview,
        "child: idle, its turn is done\nparent: idle, its turn is done"
    );
    host.swansong().shut_down().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_empty_agent_matches_omission_on_both_executors() {
    let roots = Roots::new();
    let host = hosting_a_family(&roots).await;
    for control in [
        Control::new(Executor::host(&host, "parent".into()), false),
        mcp_over(&host).await,
    ] {
        let mut outputs = Vec::new();
        for agent in [None, Some("")] {
            outputs.push(
                Status {
                    agent: agent.map(str::to_string).into(),
                }
                .execute(control.clone(), RequestContext::default())
                .await
                .unwrap(),
            );
        }
        assert_eq!(outputs[0], outputs[1]);
        assert!(outputs[0].contains("child"), "{}", outputs[0]);
        let named = Status {
            agent: "child".into(),
        }
        .execute(control.clone(), RequestContext::default())
        .await
        .unwrap();
        assert!(named.contains("child: idle"));
        assert!(
            Status { agent: " ".into() }
                .execute(control, RequestContext::default())
                .await
                .is_err()
        );
    }
    host.swansong().shut_down().await;
}

/// An archive over the host route lists the sessions that ended with it, and includes
/// the target's own worktree in the answer (it had none).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archive_names_its_cascade() {
    let roots = Roots::new();
    let host = hosting_a_family(&roots).await;
    let said = Archive {
        agent: "parent".into(),
    }
    .execute(mcp_over(&host).await, RequestContext::default())
    .await
    .unwrap();
    assert_eq!(
        said,
        "archived parent and the session it created (child); logs stay on disk; no worktree"
    );
    host.swansong().shut_down().await;
}

/// A session that works in no managed worktree reports that, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_worktree_archive_reports_none_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = hosting_a_family(&roots).await;
        let said = archive_over(&host, over, "child").await;
        assert_eq!(
            said, "archived child; its log stays on disk; no worktree",
            "over {over:?}"
        );
        host.swansong().shut_down().await;
    }
}

/// A clean worktree is removed by the archive, and the answer includes it with its
/// path, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clean_worktree_is_reported_removed_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        let said = archive_over(&host, over, "child").await;
        assert_eq!(
            said,
            format!(
                "archived child; its log stays on disk; its worktree was removed at {} \
                 (branch deleted)",
                path.display()
            ),
            "over {over:?}"
        );
        assert!(!path.exists(), "the clean worktree is gone");
        host.swansong().shut_down().await;
    }
}

/// A checkout already gone before the archive is reported as not present, never as a
/// removal this call made, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_already_absent_worktree_is_not_reported_removed_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        std::fs::remove_dir_all(&path).unwrap();

        let said = archive_over(&host, over, "child").await;
        assert_eq!(
            said, "archived child; its log stays on disk; no worktree",
            "over {over:?}"
        );
        assert!(!said.contains("removed"), "over {over:?}: {said}");
        assert!(!path.exists());
        host.swansong().shut_down().await;
    }
}

/// A tracked change on its own keeps the worktree, reported with its path and the
/// change, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tracked_change_keeps_the_worktree_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        std::fs::write(path.join("modified.txt"), "one").unwrap();
        crate::host::worktree::testing::git(&path, &["add", "modified.txt"]);
        crate::host::worktree::testing::commit(&path, "tracked");
        std::fs::write(path.join("modified.txt"), "two").unwrap();

        let said = archive_over(&host, over, "child").await;
        assert!(
            said.contains(&format!("its worktree was kept at {}", path.display())),
            "over {over:?}: {said}"
        );
        assert!(said.contains("modified.txt"), "over {over:?}: {said}");
        assert!(
            !said.contains("added.txt"),
            "over {over:?}: only the tracked change is present: {said}"
        );
        assert!(path.join("modified.txt").is_file());
        host.swansong().shut_down().await;
    }
}

/// An untracked file on its own keeps the worktree, reported with its path and the
/// file, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_untracked_file_keeps_the_worktree_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        std::fs::write(path.join("added.txt"), "new").unwrap();

        let said = archive_over(&host, over, "child").await;
        assert!(
            said.contains(&format!("its worktree was kept at {}", path.display())),
            "over {over:?}: {said}"
        );
        assert!(said.contains("added.txt"), "over {over:?}: {said}");
        assert!(
            !said.contains("modified.txt"),
            "over {over:?}: only the untracked file is present: {said}"
        );
        assert!(path.join("added.txt").is_file());
        host.swansong().shut_down().await;
    }
}

/// A worktree another session still works in is kept, and the answer says why, over
/// both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_worktree_is_reported_in_use_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        adopt_at(&roots, &host, "sibling", &path, None).await;

        let said = archive_over(&host, over, "child").await;
        assert_eq!(
            said,
            format!(
                "archived child; its log stays on disk; its worktree was kept at {}: still in \
                 use by another session",
                path.display()
            ),
            "over {over:?}"
        );
        assert!(path.is_dir(), "the shared tree stays in place");
        host.swansong().shut_down().await;
    }
}

/// A cleanup git cannot finish is reported as a failure with the path, distinct from a
/// deliberate keep, and the directory is left as it was, over both executors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_cleanup_failure_is_reported_on_both_paths() {
    for over in [Over::Hosted, Over::Mounted] {
        let roots = Roots::new();
        let host = Host::new(one_connection_registry(), baseline_env());
        let path = family_in_worktree(&roots, &host).await;
        // Break the checkout so git cannot read it: the removal fails, nothing is
        // deleted, and the answer has to include the failure rather than a removal.
        std::fs::write(path.join(".git"), "gitdir: /nonexistent\n").unwrap();

        let said = archive_over(&host, over, "child").await;
        assert!(
            said.contains(&format!(
                "its worktree cleanup failed at {}:",
                path.display()
            )),
            "over {over:?}: {said}"
        );
        assert!(!said.contains("was removed"), "over {over:?}: {said}");
        assert!(path.is_dir(), "the tree is left as it was");
        host.swansong().shut_down().await;
    }
}

/// A creation specifying a model the host cannot run is refused before anything is
/// minted, and the refusal includes what the host offers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_creation_the_host_cannot_run_names_what_it_offers() {
    let roots = Roots::new();
    let host = Host::new(one_connection_registry(), baseline_env());
    let err = Create {
        cwd: Some(roots.0.join("one")),
        name: Some("fresh".into()),
        message: Some("go".into()),
        model: Some("nope/model-x".into()),
        spotter_model: None,
        triage_shared: false,
        triage_model: None,
        config: None,
        effort: None,
        temperature: None,
        autonomous: false,
        upstream: Vec::new(),
        detached: false,
        worktree: false,
    }
    .execute(mcp_over(&host).await, RequestContext::default())
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("nope/model-x"), "{err}");
    assert!(err.contains("this host offers test/<model>"), "{err}");
    assert!(host.ids().is_empty(), "nothing minted");
    host.swansong().shut_down().await;
}
