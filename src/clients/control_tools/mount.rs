//! The merged tool set an `efference mcp` mount serves (docs/rooms.md): the agent verbs
//! and the room verbs behind one stdio MCP server.
//!
//! The two sets have different states — the agent verbs a [`Control`], the room verbs the
//! mount's ephemeral participant — so the mount state carries both and the wrapper enum
//! selects by wire-name namespace. The participant registers when the MCP handshake
//! reports the client (the `initialize` request's `clientInfo`, or the first request's
//! `_meta` on the stateless revision) and auto-joins the registered project's default room
//! from the mount's launch directory. Registration gets back the private participant id,
//! which authenticates the mount's calls, and the public address the host claimed, which is
//! what senders route to and attribution names; the address is held on the shared executor
//! so the agent verbs can name the mount without a room call. A heartbeat task keeps the
//! identity alive while the process runs; `run_stdio` disconnects on a clean exit.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};

use anyhow::{Result, anyhow};
use futures_lite::io::{AsyncRead, AsyncWrite};
use mcplease::traits::{AsToolsList, Dispatch};
use mcplease::types::{CallToolResult, RequestContext, meta_keys};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::executor::MountIdentity;
use super::rooms::RoomState;
use super::rooms::stream::Streams;
use super::{ClientExecutor, Control, Executor, Fallback, mcp, rooms};
use crate::clients::client::Client;
use crate::host::rooms::PARTICIPANT_HEARTBEAT;
use crate::record::names::tools::ROOMS_NAMESPACE;

/// The state both halves of the mount dispatch against.
#[derive(Clone)]
pub struct MountState {
    pub(super) control: Control,
    rooms: RoomState,
}

impl MountState {
    /// The state of an `efference mcp` mount dialing `host`.
    pub fn stdio(host: PathBuf) -> Self {
        let executor = ClientExecutor::new(host, Fallback::None);
        Self {
            control: Control::new(Executor::Client(executor.clone()), false),
            rooms: RoomState::mount(executor),
        }
    }

    /// The room half, for the mount's own lifetime and shutdown.
    pub fn rooms(&self) -> &RoomState {
        &self.rooms
    }
    /// The state an in-memory test mount serves through (crate tests only).
    #[cfg(test)]
    pub(crate) fn over_at(executor: ClientExecutor, cwd: PathBuf) -> Self {
        Self {
            control: Control::new(Executor::Client(executor.clone()), false),
            rooms: RoomState::mount_at(executor, cwd),
        }
    }

    /// Serve the mount over `reader`/`writer` until the input ends, then disconnect.
    /// The reader is watched for the MCP handshake: the first request that reports the
    /// client registers the participant and auto-joins its default room. Registration
    /// runs beside the protocol, so an unreachable host leaves ordinary MCP operation
    /// unaffected; a later room call registers again.
    pub async fn serve<R, W>(self, reader: R, writer: W) -> Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + 'static,
    {
        let input = self.watching_initialization(reader);
        let mut calls =
            mcplease::calls::<MountTools, _>(input, writer, self.clone(), &super::server_config());
        while let Some(call) = calls.next().await {
            tokio::spawn(call?);
        }
        self.rooms().shutdown().await;
        Ok(())
    }

    /// `reader`, with the mount noting the client name from the handshake the first time
    /// a request reports one. Tokio's spawn is what starts registration, so a reader
    /// polled outside a runtime simply passes through.
    fn watching_initialization<R>(&self, reader: R) -> Initializing<R>
    where
        R: AsyncRead + Unpin,
    {
        Initializing {
            inner: reader,
            state: self.clone(),
            pending: Vec::new(),
            seen: false,
        }
    }

    /// The handshake reported the client: record its name and register beside the
    /// protocol. A failed attempt is not surfaced — the host may not be running yet, and
    /// the first room call retries through [`Participant::id`].
    fn connected(&self, name: Option<String>) {
        let Some(participant) = self.rooms.participant() else {
            return;
        };
        participant.connected(name);
    }

    /// The participant id once registration has completed, or `None` (crate tests only).
    #[cfg(test)]
    pub(crate) async fn participant_id(&self) -> Option<String> {
        self.rooms.participant_id().await
    }
}

/// A transport reader that reports the MCP handshake to the mount as the bytes pass.
struct Initializing<R> {
    inner: R,
    state: MountState,
    /// The current line, until it ends and can be parsed.
    pending: Vec<u8>,
    /// Whether the client has been reported; after that the bytes are not inspected.
    seen: bool,
}

impl<R: AsyncRead + Unpin> AsyncRead for Initializing<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(read)) = &polled
            && !this.seen
        {
            this.pending.extend_from_slice(&buf[..*read]);
            this.scan();
        }
        polled
    }
}

impl<R> Initializing<R> {
    /// Read every complete line, and stop once one reports the client.
    fn scan(&mut self) {
        while !self.seen {
            let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') else {
                return;
            };
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = &line[..line.len().saturating_sub(1)];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Ok(request) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if let Some(reported) = reported_client(&request) {
                self.seen = true;
                self.state.connected(reported.0);
            }
        }
        self.pending.clear();
    }
}

/// The client a request reports, when it reports one at all: `initialize` carries
/// `params.clientInfo`; the stateless revision carries `clientInfo` in every request's
/// `_meta`. A handshake that named no client still registers, with no display name.
fn reported_client(request: &Value) -> Option<ReportedClient> {
    let method = request.get("method").and_then(Value::as_str);
    let params = request.get("params");
    if method == Some("initialize") {
        return Some(ReportedClient(client_name(
            params.and_then(|params| params.get("clientInfo")),
        )));
    }
    let info = params?.get("_meta")?.get(meta_keys::CLIENT_INFO)?;
    Some(ReportedClient(client_name(Some(info))))
}

/// A request that reports a client; `0` is the name, absent when it reported none.
struct ReportedClient(Option<String>);

/// An `Implementation`'s name, when it has one.
fn client_name(info: Option<&Value>) -> Option<String> {
    info.and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The mount's tool set: the agent verbs, or the room verbs, by wire name.
#[derive(Debug)]
pub enum MountTools {
    Control(mcp::Tools),
    Rooms(rooms::Tools),
}

impl<'de> Deserialize<'de> for MountTools {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de;
        let mut value = Value::deserialize(deserializer)?;
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::missing_field("name"))?;
        let prefix = format!("{ROOMS_NAMESPACE}__");
        let Some(bare) = name.strip_prefix(&prefix) else {
            return serde_json::from_value(value)
                .map(Self::Control)
                .map_err(de::Error::custom);
        };
        let bare = bare.to_string();
        if let Some(object) = value.as_object_mut() {
            object.insert("name".to_string(), Value::String(bare));
        }
        serde_json::from_value(value)
            .map(Self::Rooms)
            .map_err(de::Error::custom)
    }
}

impl AsToolsList for MountTools {
    fn tools_list() -> Vec<mcplease::types::Tool> {
        let mut list = mcp::Tools::tools_list();
        list.extend(rooms::Tools::tools_list().into_iter().map(|mut tool| {
            tool.name = format!("{ROOMS_NAMESPACE}__{}", tool.name);
            tool
        }));
        list
    }
}

impl Dispatch<MountState> for MountTools {
    async fn call(self, state: MountState, context: RequestContext) -> Result<CallToolResult> {
        state
            .rooms
            .observe(context.client_info().map(|info| info.name.to_string()));
        match self {
            Self::Control(tool) => tool.call(state.control, context).await,
            Self::Rooms(tool) => tool.call(state.rooms, context).await,
        }
    }

    async fn call_to_text(self, state: MountState, context: RequestContext) -> Result<String> {
        state
            .rooms
            .observe(context.client_info().map(|info| info.name.to_string()));
        match self {
            Self::Control(tool) => tool.call_to_text(state.control, context).await,
            Self::Rooms(tool) => tool.call_to_text(state.rooms, context).await,
        }
    }
}

/// The participant's held identity. One mutex covers both fields so a disconnect cannot
/// interleave with a registration: once `ended` is set, no call mints a new participant.
#[derive(Default)]
struct Identity {
    id: Option<String>,
    ended: bool,
}

/// The mount's temporary identity (docs/rooms.md): minted by the host, held only for this
/// connection, removed on disconnect. The heartbeat is the liveness signal; nothing else
/// in the mount refreshes it.
pub(super) struct Participant {
    executor: ClientExecutor,
    cwd: PathBuf,
    /// The address this mount proposes, `<harness>/<pair>`. Set once from the handshake's
    /// `clientInfo`; the registration path sends it and the host answers with what it
    /// claimed, which may be a different pair.
    name: StdMutex<String>,
    /// The host-minted id, `None` until registered and again after the host loses it,
    /// and whether the mount has disconnected.
    identity: tokio::sync::Mutex<Identity>,
    /// Whether the heartbeat task has been spawned.
    started: AtomicBool,
    /// The rooms joined by explicit calls, so a re-registration can rejoin them.
    joined: StdMutex<BTreeSet<String>>,
    /// The mount's follow streams, served on loopback for a client's `Monitor`.
    streams: Streams,
    /// A counter bumped whenever an explicit join or leave completes, so a combined
    /// Monitor reconciles its room sources without polling (docs/rooms.md).
    memberships: tokio::sync::watch::Sender<u64>,
}

impl Participant {
    pub(super) fn new(executor: &ClientExecutor, cwd: PathBuf) -> Arc<Self> {
        executor.mark_mount();
        let (memberships, _) = tokio::sync::watch::channel(0);
        let participant = Arc::new(Self {
            executor: executor.clone(),
            cwd,
            name: StdMutex::new(String::new()),
            identity: tokio::sync::Mutex::default(),
            started: AtomicBool::new(false),
            joined: StdMutex::new(BTreeSet::new()),
            streams: Streams::default(),
            memberships,
        });
        // The same owner the room verbs register through, reachable from the agent verbs
        // so an eligible send can register on demand (docs/rooms.md).
        executor.set_registrar(Arc::downgrade(&participant));
        participant
    }

    /// A receiver for the membership counter: `changed()` resolves after each explicit
    /// join or leave, and the latest value is stored, so a reconcile that races an arm is
    /// not lost.
    pub(super) fn membership_watch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.memberships.subscribe()
    }

    /// Note that the mount's memberships changed, waking every open combined Monitor.
    fn memberships_changed(&self) {
        self.memberships
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// The mount's public address once registration completed, ensuring it has
    /// (docs/rooms.md).
    pub(super) async fn address(&self) -> Result<String> {
        self.id().await?;
        self.executor
            .mount_identity()
            .map(|identity| identity.address)
            .ok_or_else(|| anyhow!("this mount's room identity is not registered"))
    }

    /// The loopback URL of the combined Monitor: direct messages and joined-room posts on
    /// one connection (docs/rooms.md).
    pub(super) async fn monitor_url(self: &Arc<Self>) -> Result<String> {
        self.streams.monitor_url(self).await
    }

    /// Note the client's reported name and make sure the lifetime task runs. Idempotent:
    /// only the first call with a runtime spawns.
    pub(super) fn observe(self: &Arc<Self>, name: Option<String>) {
        // The first report names the mount; later calls (one per tool call) repeat the same
        // client name and must not draw a new random pair. The address, once made, is what
        // `register` proposes; the host may claim a different one, and only the claim is
        // ever an attribution.
        if let Ok(mut held) = self.name.lock()
            && held.is_empty()
        {
            *held = super::mount_address::propose(name);
        }
        if !self.started.swap(true, Ordering::SeqCst) {
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                self.started.store(false, Ordering::SeqCst);
                return;
            };
            let participant = Arc::clone(self);
            handle.spawn(async move { participant.lifetime().await });
        }
    }

    /// The MCP handshake reported the client: keep its name and register now. The
    /// registration runs as a task of its own, so `initialize` is answered whether or not
    /// the host is reachable; a room call retries through [`Self::id`] if it was not.
    pub(super) fn connected(self: &Arc<Self>, name: Option<String>) {
        self.observe(name);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let participant = Arc::clone(self);
        handle.spawn(async move {
            if let Err(error) = participant.id().await {
                log::debug!("no room participant after the MCP handshake: {error:#}");
            }
        });
    }

    /// This mount's identity, registering now if it has none: the handshake attempt may
    /// have failed with the host down, and a room verb needs an identity either way. A
    /// mount that has disconnected never mints another.
    pub(super) async fn id(&self) -> Result<String> {
        let mut held = self.identity.lock().await;
        if held.ended {
            return Err(anyhow!("this mount has disconnected its room participant"));
        }
        if let Some(id) = held.id.as_ref() {
            return Ok(id.clone());
        }
        let id = self.register().await?;
        held.id = Some(id.clone());
        Ok(id)
    }

    /// The host client this mount reads through.
    pub(super) fn client(&self) -> Result<Client> {
        self.executor.host_client()
    }

    /// Forget the held identity and register again. The host may have restarted, or
    /// expired this participant while the mount was quiet; the next call registers anyway,
    /// and a follow handshake uses this to recover before refusing a connection. A
    /// disconnected mount does not remint.
    pub(super) async fn reregister(&self) -> Result<String> {
        let mut held = self.identity.lock().await;
        if held.ended {
            return Err(anyhow!("this mount has disconnected its room participant"));
        }
        held.id = None;
        let id = self.register().await?;
        held.id = Some(id.clone());
        Ok(id)
    }

    /// Make sure the mount holds a registration, waiting on one already in flight. The
    /// room verbs and an eligible `message` register through this same owner
    /// (docs/rooms.md), so either path shares the other's registration.
    pub(super) async fn ensure(&self) -> Result<()> {
        self.id().await.map(drop)
    }

    /// Replace the identity after the host refused `stale` before delivery. If another
    /// call already replaced it, keep that registration; otherwise register once and let
    /// the rest of the concurrent calls use what this one minted.
    pub(super) async fn renew(&self, stale: &str) -> Result<()> {
        let mut held = self.identity.lock().await;
        if held.ended {
            return Err(anyhow!("this mount has disconnected its room participant"));
        }
        match held.id.as_deref() {
            Some(current) if current == stale => held.id = None,
            Some(_) => return Ok(()),
            None => {}
        }
        let id = self.register().await?;
        held.id = Some(id);
        Ok(())
    }

    /// The loopback URL a client's `Monitor` follows `room` on (docs/rooms.md). Minting
    /// checks no membership: every connection's handshake does, so a room left after the
    /// URL was handed out is refused.
    pub(super) async fn follow_url(
        self: &Arc<Self>,
        room: &str,
        since: Option<u64>,
    ) -> Result<String> {
        self.streams.url(self, room, since).await
    }

    async fn register(&self) -> Result<String> {
        let name = {
            let mut held = self
                .name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.is_empty() {
                *held = super::mount_address::propose(None);
            }
            held.clone()
        };
        let client = self.executor.host_client()?;
        let ticket = client.register_room_participant(&name, &self.cwd).await?;
        self.executor
            .set_mount_identity(MountIdentity::new(&ticket.participant, &ticket.address));
        // A re-registration rejoins what this mount explicitly joined; the default room
        // came with the ticket. The host's scrollback is empty after a restart, so this
        // is the membership, not the history.
        let joined: Vec<String> = self
            .joined
            .lock()
            .map_or_else(|_| Vec::new(), |joined| joined.iter().cloned().collect());
        for room in joined {
            if !ticket.rooms.contains(&room) {
                let _ = client
                    .room_participant_join(&ticket.participant, &room)
                    .await;
            }
        }
        Ok(ticket.participant)
    }

    /// Record a room this mount explicitly joined, so a re-registration restores it.
    pub(super) fn remember_join(&self, room: &str) {
        if let Ok(mut joined) = self.joined.lock() {
            joined.insert(room.to_string());
        }
        self.memberships_changed();
    }

    /// Stop following a room as the mount begins to leave it: the stream closes with `LEFT`
    /// before the host drops the membership, so its in-flight read cannot be mistaken for a
    /// membership revoked behind the mount's back.
    pub(super) fn leaving(&self, room: &str) {
        self.streams.close(room);
    }

    /// Record an explicit leave and close the room's follow streams (docs/rooms.md): a
    /// stream outlives a closed `Monitor`, never the membership.
    pub(super) fn remember_leave(&self, room: &str) {
        if let Ok(mut joined) = self.joined.lock() {
            joined.remove(room);
        }
        self.streams.close(room);
        self.memberships_changed();
    }

    /// Keep an existing identity alive for as long as the process runs (docs/rooms.md).
    /// The task never mints one: the handshake or a room call does. An error clears the
    /// id: the host either restarted or expired the participant, and the next call
    /// registers again. A disconnect ends the loop.
    async fn lifetime(self: Arc<Self>) {
        loop {
            tokio::time::sleep(PARTICIPANT_HEARTBEAT).await;
            let id = {
                let held = self.identity.lock().await;
                if held.ended {
                    return;
                }
                held.id.clone()
            };
            let Some(id) = id else {
                continue;
            };
            let heartbeat = match self.executor.host_client() {
                Ok(client) => client.room_participant_heartbeat(&id).await,
                Err(error) => Err(error),
            };
            if heartbeat.is_err() {
                // Host restarted, or the participant expired while the mount was quiet.
                // Only this id is cleared: a concurrent re-registration may already have
                // replaced it.
                let mut held = self.identity.lock().await;
                if held.id.as_deref() == Some(id.as_str()) {
                    held.id = None;
                    self.executor.clear_mount_identity();
                }
            }
        }
    }

    /// The participant id once registered, or `None`; never registers (crate tests only).
    #[cfg(test)]
    pub(super) async fn held_id(&self) -> Option<String> {
        self.identity.lock().await.id.clone()
    }

    /// The mount is exiting: drop the identity now rather than leaving it for the crash
    /// TTL. The `ended` flag goes up first, so a call still in flight cannot mint a new
    /// participant behind the delete. Best effort — a host that is already gone has
    /// nothing to remove.
    pub(super) async fn disconnect(&self) {
        let id = {
            let mut held = self.identity.lock().await;
            if held.ended {
                return;
            }
            held.ended = true;
            held.id.take()
        };
        self.executor.clear_mount_identity();
        if let Some(id) = id
            && let Ok(client) = self.executor.host_client()
        {
            let _ = client.disconnect_room_participant(&id).await;
        }
    }
}
