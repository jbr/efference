//! The `lsp` built-ins (docs/tools.md): structural-lsp's `definition`, `references` and
//! `rename`, served in-process under `lsp__<tool>` against the language servers the host
//! shares among its sessions.

use super::*;
use std::path::Path;
use std::sync::Arc;

use structural_lsp::host::AgentId;
use structural_lsp::session::Session;
use structural_lsp::tools::Tools;

use crate::record::names::tools::{LSP_NAMESPACE, NAMESPACE_SEPARATOR};
use crate::record::session_dir::SESSION_BASE;

/// The host-wide language-server host: its workspaces are keyed by project root, so the
/// sessions in one project share one set of servers.
pub use structural_lsp::host::Host as LanguageServers;

/// Every tool the namespace serves, by wire name.
pub fn wire_names() -> impl Iterator<Item = String> {
    <Tools as AsToolsList>::tools_list()
        .into_iter()
        .map(|tool| format!("{LSP_NAMESPACE}{NAMESPACE_SEPARATOR}{}", tool.name))
}

/// Whether `role` mounts any `lsp` tool. Boot asks before binding, since binding starts the
/// project's language servers.
pub fn enabled(role: &crate::config::Config) -> bool {
    wire_names().any(|name| role.tool_enabled(&name))
}

/// The environment a session's binding gives its project root's language servers: the
/// session's resolved child environment, which is what `bash` starts with before its
/// per-session `TMPDIR` (docs/tools.md, docs/env.md).
pub(crate) fn session_environment(
    policy: &crate::config::env_table::EnvPolicy,
) -> std::collections::HashMap<std::ffi::OsString, std::ffi::OsString> {
    policy
        .child_env()
        .resolved()
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
}

/// The mounted provider: structural's tool set over one session's binding, and the
/// session's interest in that binding's project root.
///
/// Field order is drop order. The server drops its `Session` first, which stops nothing
/// while the interest still holds the workspace; the interest drops second and releases it.
pub struct Lsp {
    pub(super) server: McpServer<Session, Tools>,
    _interest: Interest,
}

impl Lsp {
    /// Bind session `id` at `cwd`, its working directory. Binding finds or creates the
    /// workspace for the project root above `cwd` and starts its servers without waiting
    /// for them; finding the root reads the filesystem, so it runs on the blocking pool.
    pub async fn bind(
        servers: Arc<LanguageServers>,
        id: &str,
        cwd: PathBuf,
        env: std::collections::HashMap<std::ffi::OsString, std::ffi::OsString>,
    ) -> anyhow::Result<Self> {
        let agent = AgentId::new(id);
        let session = tokio::task::spawn_blocking({
            let servers = Arc::clone(&servers);
            let agent = agent.clone();
            move || servers.bind(agent, &cwd, &env)
        })
        .await?;
        Ok(Self {
            server: McpServer::from_state_namespaced(session, &[], LSP_NAMESPACE),
            _interest: Interest { servers, agent },
        })
    }

    /// Run one call. A query can wait minutes on a server's first index, so unlike the
    /// other embedded servers this one races `abort`: a kill abandons the call, whose body
    /// finishes on the blocking pool holding the workspace until it does.
    pub(super) async fn run(
        &self,
        call: &ToolCall,
        abort: impl Future<Output = Interrupt> + Send,
    ) -> RawResult {
        let run = self.server.run_call(&call.name, &call.input);
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            interrupt = abort => match interrupt {
                Interrupt::Kill => RawResult::error(format!(
                    "`{}` call cancelled by the operator",
                    call.name
                )),
                // Detach is bash-only and keeps waiting.
                Interrupt::Detach => run.await,
            },
        }
    }
}

/// One session's interest in the workspace it bound. Dropping it ends the interest; when
/// it was the last on that project root, the root's servers stop, and stopping joins their
/// threads with a bounded grace — so the release runs on the blocking pool, not on
/// whichever worker dropped the toolbox.
struct Interest {
    servers: Arc<LanguageServers>,
    agent: AgentId,
}

impl Drop for Interest {
    fn drop(&mut self) {
        let servers = Arc::clone(&self.servers);
        let agent = self.agent.clone();
        let release = move || servers.agent_ended(&agent);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(release)),
            Err(_) => release(),
        }
    }
}

/// How long [`shut_down`] waits for admitted calls and graceful server exits before it
/// forces the servers. Each server's own grace is shorter and every server's runs at
/// once, so this is reached only when a call is still busy with local work.
const FORCE_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// The forced-shutdown deadline, shared by everything the host owns: language
/// servers here and the sessions' process groups in
/// [`OwnedChildren`](crate::platform::children::OwnedChildren). Killing a process
/// group and reaping its leader takes milliseconds; this is the bound for a
/// reaping thread stranded on a pipe.
pub(crate) const REAP_BOUND: std::time::Duration = std::time::Duration::from_secs(2);

/// The host's language servers, reporting to the log. Constructing them starts nothing:
/// a workspace and its servers start when a session binds.
pub fn language_servers() -> Arc<LanguageServers> {
    Arc::new(
        LanguageServers::new()
            .with_operator(Arc::new(LogOperator))
            .with_server_log(Arc::new(LogServerLines))
            .with_config_source(workspace_config),
    )
}

/// A workspace's configuration: its `structural.toml`, plus one `ignore` pattern for
/// efference's own session directories. Those sit under whatever working directory a session
/// started in, so the pattern matches them at any depth. structural skips hidden
/// directories already; the pattern states efference's own fact rather than relying on that
/// rule (docs/tools.md).
fn workspace_config(root: &Path) -> anyhow::Result<structural_lsp::config::Config> {
    let mut config = structural_lsp::config::Config::load(root)?;
    config.ignore.push(format!("{SESSION_BASE}/"));
    Ok(config)
}

/// Stop `servers` when `swansong` begins shutting down, and hold `swansong`'s completion
/// until they are reaped (docs/tools.md). The stop begins with the shutdown rather than
/// after the sessions have ended: a call still running when it begins fails once its
/// server has gone, instead of keeping its session, and so the host, waiting.
pub fn stop_on_shutdown(swansong: &trillium_tokio::Swansong, servers: Arc<LanguageServers>) {
    let reaped = swansong.guard();
    let shutting_down = swansong.shutting_down();
    tokio::spawn(async move {
        shutting_down.await;
        shut_down(servers).await;
        drop(reaped);
    });
}

/// Stop every language server `servers` started: close admission, which starts every
/// server's graceful exit, wait on the blocking pool for admitted calls and every child's
/// reaping, and force the servers when that takes longer than [`FORCE_AFTER`]. A forced
/// call fails rather than answering partly.
pub async fn shut_down(servers: Arc<LanguageServers>) {
    servers.request_shutdown();
    let wait = tokio::task::spawn_blocking({
        let servers = Arc::clone(&servers);
        move || servers.wait_shutdown()
    });
    tokio::pin!(wait);
    if tokio::time::timeout(FORCE_AFTER, &mut wait).await.is_err() {
        log::warn!("language servers still stopping after {FORCE_AFTER:?}; forcing them");
        servers.force_shutdown();
        let _ = wait.await;
    }
}

/// Close language-server admission and kill every server started. `force_shutdown`
/// sets `stopped` and `forced`, shuts the lifetime `Swansong`, and forces every
/// registered child — all under the lock `admit` and `register` take — so a launch
/// admitted just before it either registered first (and is forced here) or is
/// refused at registration and torn down. No separate `request_shutdown` is needed:
/// the forced transition closes the same admission and ends the same song.
pub(crate) fn begin_forced_exit(servers: &LanguageServers) {
    servers.force_shutdown();
}

/// Wait for the forced servers to be reaped. The caller bounds this with the
/// shared forced-shutdown deadline ([`REAP_BOUND`]); a thread stranded here dies
/// with the process.
pub(crate) async fn wait_reaped(servers: Arc<LanguageServers>) {
    let reaping = tokio::task::spawn_blocking(move || servers.wait_shutdown());
    let _ = reaping.await;
}

/// structural's operator events — a server that would not start, a fallback, a language
/// nothing serves, a server released, a watch lost — logged at info.
struct LogOperator;

impl structural_lsp::operator::Operator for LogOperator {
    fn event(&self, event: &structural_lsp::operator::Event) {
        log::info!("{event}");
    }
}

/// What the language servers write to their stderr, at `trace`: a server's own log is
/// diagnostics for whoever is debugging that server, so the host's log shows it only when
/// asked to, with `RUST_LOG=efference::tools::lsp=trace` (docs/tools.md).
struct LogServerLines;

impl structural_lsp::lsp::server_log::ServerLog for LogServerLines {
    fn line(&self, line: &structural_lsp::lsp::server_log::ServerLine<'_>) {
        log::trace!("{} ({}): {}", line.server, line.root.display(), line.text);
    }
}

#[cfg(test)]
mod test;
