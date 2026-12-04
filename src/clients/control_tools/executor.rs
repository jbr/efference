//! The HTTP-over-control-channel executor the command line and `efference mcp` use
//! (docs/tools.md): which session a call reaches, the reads every verb shares, and the
//! agents an MCP mount watches for `wait` and streams (docs/operating.md).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde_json::Value;

use super::mount::Participant;
use super::stream::Streams;
use super::watch::Watch;
use crate::clients::client::{Client, Waited};
use crate::protocol::status::StatusView;
use crate::protocol::transcript::PageStart;

/// A mount's ephemeral room identity (docs/rooms.md): the private participant id its calls
/// authenticate with, and the public address it is shown and reached by. Both come from one
/// registration; a CLI has neither.
#[derive(Clone, Debug, Default)]
pub(super) struct MountIdentity {
    pub(super) credential: String,
    pub(super) address: String,
}

impl MountIdentity {
    pub(super) fn new(credential: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            credential: credential.into(),
            address: address.into(),
        }
    }
}

/// The identity a mount registers, and whether this executor belongs to a mount at all.
/// `expects` is what keeps a CLI's `message` from waiting for an identity that never comes.
#[derive(Default)]
struct MountCell {
    identity: Mutex<Option<MountIdentity>>,
    expects: AtomicBool,
    changed: tokio::sync::Notify,
    /// The owner that mints the identity, set when the mount builds its participant
    /// (docs/rooms.md). Weak because the participant holds this executor: a live mount
    /// keeps the owner, and a test executor without one still waits for a registration
    /// another path may have started.
    registrar: Mutex<Option<Weak<Participant>>>,
}

/// The HTTP-over-control-channel executor used by the CLI and MCP mounts. An operator
/// client: it drives every session the host holds (docs/tools.md).
#[derive(Clone)]
pub struct ClientExecutor {
    host: PathBuf,
    /// A host reached over something other than its socket: a test's in-memory
    /// transport. `None` dials `host`.
    host_client: Option<Arc<Client>>,
    /// Shared by every clone, so a fallback resolved by one call is kept for the
    /// rest.
    fallback: Arc<Mutex<Fallback>>,
    /// Where this mount's next page of each session's transcript starts, by id
    /// (docs/tools.md): an entry's seq, or a call's `seq.n` when the page cut inside
    /// the entry's calls, with the window of the run of pages it continues. Shared by
    /// every clone, like the fallback; never logged.
    cursors: Arc<Mutex<HashMap<String, PageStart>>>,
    /// The agents this mount watches and what it has shown of each, for `wait`
    /// (docs/operating.md). Shared by every clone, so concurrent calls use one set.
    watch: Arc<Watch>,
    /// This mount's status streams (docs/operating.md). Shared by every clone, so one
    /// server and one token per agent serve every call.
    streams: Arc<Streams>,
    /// This mount's ephemeral room identity, set when its registration completes
    /// (docs/rooms.md). Shared by every clone. A CLI leaves it empty.
    mount: Arc<MountCell>,
}

/// Which session a client executor drives when a call names no `agent`.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum Fallback {
    /// One already reached: a test's in-memory transport.
    Client(Client),
    /// The one session the host lists in this directory, found on first use and
    /// then kept. The command line's default, so `efference control state` in a
    /// directory with one session needs no `--agent` and a host-only verb never
    /// triggers discovery.
    Discover,
    /// Nothing: the server was mounted against the host, and every call names its
    /// agent. `efference mcp`'s default.
    None,
}

/// Whether two paths refer to the same directory: by canonical form when both
/// resolve, else as spelled (a session's identity contains the cwd its creator
/// sent, which is `current_dir` here when it is this directory).
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

impl ClientExecutor {
    pub(super) fn new(host: PathBuf, fallback: Fallback) -> Self {
        Self {
            host,
            host_client: None,
            fallback: Arc::new(Mutex::new(fallback)),
            cursors: Arc::default(),
            watch: Arc::default(),
            streams: Arc::default(),
            mount: Arc::default(),
        }
    }

    /// An executor whose host is `host`, reached over whatever transport that client
    /// has — the interface a test drives a real host router through in memory. Every
    /// call names its agent, as on `efference mcp`.
    #[cfg(test)]
    pub(crate) fn over(host: Client) -> Self {
        Self {
            host_client: Some(Arc::new(host)),
            ..Self::new(
                PathBuf::from("/nonexistent/efference/host.sock"),
                Fallback::None,
            )
        }
    }

    /// An executor over `host` whose default session is `id` on it, for the verbs
    /// that may omit the agent.
    #[cfg(test)]
    pub(crate) fn defaulting_to(host: Client, id: &str) -> Self {
        let session = Client::clone(&host).with_prefix(&format!("/sessions/{id}"));
        Self {
            fallback: Arc::new(Mutex::new(Fallback::Client(session))),
            ..Self::over(host)
        }
    }

    /// Whether a call that names no agent reads the host as a whole rather than one
    /// session: nothing names a session for this mount.
    pub(super) fn host_wide(&self) -> bool {
        !matches!(
            &*self
                .fallback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Fallback::Client(_)
        )
    }

    /// The client for one call: the `agent` id if given — a session the host
    /// lists — else the fallback. Without a fallback, a call that names no agent
    /// is an error that says what the host holds.
    pub(super) async fn client(&self, agent: Option<&str>) -> Result<Client> {
        if let Some(name) = agent {
            if let Some(host) = &self.host_client {
                return Ok(Client::clone(host).with_prefix(&format!("/sessions/{name}")));
            }
            return named(self.host_client().ok(), &self.host, name).await;
        }
        // Cloned out rather than held: resolving awaits, and the lock is sync.
        // Two calls racing to resolve both reach the same answer.
        let fallback = self
            .fallback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match fallback {
            Fallback::Client(client) => Ok(client),
            Fallback::Discover => {
                let client = self.discover().await?;
                *self
                    .fallback
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Fallback::Client(client.clone());
                Ok(client)
            }
            Fallback::None => {
                let held = match self.host_client() {
                    Ok(host) => match host.list_sessions().await {
                        Ok(ids) if ids.is_empty() => {
                            "the host holds no sessions; `create` one".to_string()
                        }
                        Ok(ids) => format!("the host holds: {}", ids.join(", ")),
                        Err(e) => format!("the host could not be listed: {e:#}"),
                    },
                    Err(e) => e.to_string(),
                };
                Err(anyhow!(
                    "pass `agent`: this server is mounted against the host, not one session ({held})"
                ))
            }
        }
    }

    /// The one session the host lists in this directory. The listing is scoped to
    /// it: one host serves many projects, and a verb run here means a session here
    /// (docs/control-channel.md). A listing without a cwd is kept.
    async fn discover(&self) -> Result<Client> {
        let mut hosted: Vec<String> = if Self::is_live(&self.host) {
            let here = std::env::current_dir()?;
            Client::new(&self.host)
                .sessions()
                .await?
                .into_iter()
                .filter(|listing| {
                    listing
                        .cwd
                        .as_deref()
                        .is_none_or(|cwd| same_dir(Path::new(cwd), &here))
                })
                .map(|listing| listing.id)
                .collect()
        } else {
            Vec::new()
        };
        match hosted.len() {
            0 => Err(anyhow!(
                "no live efference session found here — create one with `efference control create`, or pass --agent"
            )),
            1 => Ok(Client::at(
                &self.host,
                &format!("/sessions/{}", hosted.pop().unwrap()),
            )),
            _ => Err(anyhow!(
                "multiple live sessions ({}); pass --agent to choose",
                hosted.join(", ")
            )),
        }
    }

    fn is_live(socket: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }

    /// A client at the host's socket root, for the listener's own routes. Checked
    /// live first, so a host that is not running reads as that rather than as a
    /// connection error inside a request.
    pub(super) fn host_client(&self) -> Result<Client> {
        if let Some(host) = &self.host_client {
            return Ok(Client::clone(host));
        }
        if !Self::is_live(&self.host) {
            return Err(anyhow!(
                "no host at {}; start one with `efference --host`",
                self.host.display()
            ));
        }
        Ok(Client::new(&self.host))
    }

    /// This executor belongs to an `efference mcp` mount that will register a room
    /// identity. `message` uses it to wait for a registration in flight instead of sending
    /// as the operator (docs/rooms.md).
    pub(super) fn mark_mount(&self) {
        self.mount.expects.store(true, Ordering::SeqCst);
    }

    /// Whether this executor belongs to a mount.
    pub(super) fn expects_mount(&self) -> bool {
        self.mount.expects.load(Ordering::SeqCst)
    }

    /// The identity a registration minted, if it is still held.
    pub(super) fn mount_identity(&self) -> Option<MountIdentity> {
        self.mount
            .identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The address this mount is attributed under: the one the host claimed. Before
    /// registration answers there is none — the proposed pair is not used, because another
    /// live mount may already hold it (docs/rooms.md). A reader recognizes its own turns
    /// by the returned string.
    pub(super) fn mount_address(&self) -> Option<String> {
        self.mount_identity().map(|identity| identity.address)
    }

    /// Record a registration's identity and wake a bounded wait.
    pub(super) fn set_mount_identity(&self, identity: MountIdentity) {
        *self
            .mount
            .identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(identity);
        self.mount.changed.notify_waiters();
    }

    /// Forget the identity (a disconnect, or the host losing the participant). Once the
    /// participant is gone the host may give that address to another mount, so attribution
    /// must not keep naming it.
    pub(super) fn clear_mount_identity(&self) {
        *self
            .mount
            .identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// The identity, waiting up to `bound` for a registration in flight. A mount registers
    /// at the MCP handshake, so the wait is usually zero; the bound keeps a mount whose
    /// registration failed from delaying a call indefinitely.
    pub(super) async fn await_mount_identity(&self, bound: Duration) -> Option<MountIdentity> {
        if !self.expects_mount() {
            return self.mount_identity();
        }
        let deadline = Instant::now() + bound;
        loop {
            let mut notified = std::pin::pin!(self.mount.changed.notified());
            notified.as_mut().enable();
            if let Some(identity) = self.mount_identity() {
                return Some(identity);
            }
            if !self.expects_mount() {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return None;
            }
        }
    }

    /// Give this executor the owner that mints its room identity (docs/rooms.md). Every
    /// clone shares the cell, so a verb dispatched through [`Control`](super::Control)
    /// reaches the same owner the room verbs register through.
    pub(super) fn set_registrar(&self, registrar: Weak<Participant>) {
        *self
            .mount
            .registrar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(registrar);
    }

    /// The identity a mount send needs, registering it now when the mount holds none
    /// (docs/rooms.md). A registration already in flight is waited on: the registrar
    /// serializes them, so concurrent sends share one. An executor with no registrar falls
    /// back to waiting for one the MCP handshake started, then refuses.
    pub(super) async fn ensure_mount_identity(&self, bound: Duration) -> Result<MountIdentity> {
        if let Some(identity) = self.mount_identity() {
            return Ok(identity);
        }
        let Some(registrar) = self.registrar() else {
            return self.await_mount_identity(bound).await.ok_or_else(|| {
                anyhow!(
                    "this mount's room identity is not registered yet; retry after a room \
                     verb registers it"
                )
            });
        };
        registrar.ensure().await?;
        self.mount_identity()
            .ok_or_else(|| anyhow!("the mount registered but holds no room identity"))
    }

    /// Replace a credential the host refused before delivery (docs/rooms.md). Concurrent
    /// sends that lost the same credential share one registration: the registrar keeps the
    /// first and hands the rest the identity it minted. Fails when there is no registration
    /// owner to renew through.
    pub(super) async fn renew_mount_identity(&self, stale: &str) -> Result<MountIdentity> {
        let registrar = self.registrar().ok_or_else(|| {
            anyhow!(
                "the host refused this mount's room identity but it cannot be renewed: this \
                 mount has no registration owner"
            )
        })?;
        registrar.renew(stale).await?;
        self.mount_identity()
            .ok_or_else(|| anyhow!("the mount renewed but holds no room identity"))
    }

    /// The owner that mints this mount's identity, when one is still alive.
    fn registrar(&self) -> Option<Arc<Participant>> {
        self.mount
            .registrar
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// Where this mount's next page of `id`'s transcript starts.
    pub(super) fn cursor(&self, id: &str) -> Option<PageStart> {
        self.cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .copied()
    }

    /// Record where this mount's next page of `id`'s transcript starts.
    pub(super) fn set_cursor(&self, id: &str, seq: PageStart) {
        self.cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string(), seq);
    }

    /// Watch `id` for `wait` from now on (docs/operating.md). `shown` is the status this
    /// mount just showed of it — a creation's — or `None` when it has shown none.
    pub(crate) fn watch(&self, id: &str, shown: Option<&StatusView>) -> Result<()> {
        self.watch.add(&self.host_client()?, id, shown);
        Ok(())
    }

    /// Watch `id`, which a `wait` named: an error naming what the host holds when the
    /// host does not hold it.
    pub(super) async fn watch_named(&self, id: &str) -> Result<()> {
        if self.watch.contains(id) {
            return Ok(());
        }
        let host = self.host_client()?;
        let ids = host.list_sessions().await?;
        if !ids.iter().any(|held| held == id) {
            return Err(match ids.is_empty() {
                true => anyhow!("no agent {id:?} on this host, which holds none; `create` one"),
                false => anyhow!("no agent {id:?} on this host; it holds {}", ids.join(", ")),
            });
        }
        self.watch.add(&host, id, None);
        Ok(())
    }

    /// The watched set (docs/operating.md).
    pub(super) fn watched(&self) -> &Watch {
        &self.watch
    }

    /// The URL of `agent`'s status stream on this mount (docs/operating.md); the first
    /// binds the stream server. `reader` is the client a frame names "you".
    pub(super) async fn stream_url(&self, agent: &str, reader: Option<&str>) -> Result<String> {
        self.streams.url(&self.host_client()?, agent, reader).await
    }

    /// A client for the hosted session `id`, through the host's socket.
    pub(super) fn hosted(&self, id: &str) -> Result<Client> {
        Ok(self.host_client()?.with_prefix(&format!("/sessions/{id}")))
    }

    /// Run a waiting call and answer with its `/state` and whether it settled, bounded
    /// by `timeout_s` measured from the start of the call. `first` is the acting request
    /// (a bare settle, or a creation's wait). The host caps each wait and says so
    /// (docs/control-api.md), so a capped answer is followed by fresh settle polls until
    /// one is settled or the deadline passes; an omitted `timeout_s` has no deadline
    /// (docs/operating.md).
    pub(super) async fn settle_within<F>(
        &self,
        client: &Client,
        timeout_s: Option<u64>,
        first: F,
    ) -> Result<Waited>
    where
        F: Future<Output = Result<Waited>>,
    {
        let wait = async {
            let mut answer = first.await?;
            while !answer.settled {
                answer = client.settle().await?;
            }
            Ok(answer)
        };
        let Some(seconds) = timeout_s else {
            return wait.await;
        };
        match tokio::time::timeout(Duration::from_secs(seconds), wait).await {
            Ok(result) => result,
            Err(_) => Ok(Waited {
                body: client.state().await?,
                settled: false,
            }),
        }
    }
}

/// The session `name`, resolved through `host` — a client at the host's socket root,
/// `None` when none is running — wherever this process runs (docs/control-channel.md).
/// `host_socket` is the host's path, for the error.
pub(crate) async fn named(host: Option<Client>, host_socket: &Path, name: &str) -> Result<Client> {
    let mut listed = None;
    if let Some(host) = &host {
        match host.list_sessions().await {
            Ok(ids) if ids.iter().any(|id| id == name) => {
                return Ok(host.clone().with_prefix(&format!("/sessions/{name}")));
            }
            Ok(_) => {}
            Err(e) => listed = Some(format!("{e:#}")),
        }
    }
    let host_says = match (host, listed) {
        (None, _) => format!("no host is running at {}", host_socket.display()),
        (Some(_), Some(why)) => format!(
            "the host at {} could not be listed: {why}",
            host_socket.display()
        ),
        (Some(_), None) => format!("the host at {} does not list it", host_socket.display()),
    };
    Err(anyhow!("no live session {name:?}: {host_says}"))
}

/// A `/state` body's status view (docs/control-api.md).
pub(super) fn status_in(state: &Value) -> Result<StatusView> {
    serde_json::from_value(state.get("status").cloned().unwrap_or(Value::Null))
        .map_err(|e| anyhow!("the host's state has no readable status: {e}"))
}

/// `client`'s session's `/state`, parsed.
pub(super) async fn state_of(client: &Client) -> Result<Value> {
    Ok(serde_json::from_str(&client.state().await?)?)
}
