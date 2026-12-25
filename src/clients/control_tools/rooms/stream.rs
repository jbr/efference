//! The mount's follow streams (docs/rooms.md): one read-only WebSocket per room, and one
//! combined Monitor carrying the mount's direct messages and every joined room's new posts.
//! Both are served on loopback so a client can point a notification pump at them (Claude
//! Code's `Monitor`).
//!
//! The server binds `127.0.0.1:0` when the first follow URL is asked for and serves until
//! the mount exits. A room's stream is the path of one random token, minted on the first
//! request for that room and reused after; the combined Monitor has one token per mount,
//! minted when its URL is first asked for. Any other path is a 404. A room's handshake
//! checks that the mount's participant is still a member, so a connection cannot read a
//! room it joined and then left: a non-member is refused with a 403, and a host that cannot
//! be read with a 503. Each room connection follows by long-polling the participant's
//! history route with its own cursor, so the socket is a notification channel and the
//! caller's `history` call remains the catch-up.
//!
//! The Monitor starts each joined room at its head on connect and reconciles its sources as
//! the mount joins and leaves. Its inbox source holds a non-destructive read of the same
//! FIFO `wait` reads open — a long peek, then an unopposed take — so a direct message goes
//! to whichever consumer asks first. If that source loses the participant or host, the
//! connection closes with 1011 rather than waiting silently, and a still-joined room whose
//! source cannot be read does the same; a room the mount left is simply removed.
//! Leaving a room closes that room's connections with 1000, and a membership lost while
//! connected does too; a host that cannot be read closes with 1011. A `Monitor` closing its
//! connection is not a leave: its teardown aborts the sources and never drains the inbox, so
//! it takes no message still queued, though a take already in flight can be lost — the
//! handoff is at most once (docs/rooms.md).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_lite::StreamExt;
use tokio::sync::broadcast;
use trillium::{Conn, Status};
use trillium_tokio::Swansong;
use trillium_websockets::tungstenite::protocol::CloseFrame;
use trillium_websockets::tungstenite::protocol::frame::coding::CloseCode;
use trillium_websockets::{Message, WebSocket, WebSocketConfig, WebSocketConn};

use super::super::mount::Participant;
use crate::clients::client::Client;
use crate::protocol::rooms::{HISTORY_MAX, HistoryWindow};

#[cfg(test)]
mod test;

/// A token's random bytes: 256 bits, 43 characters of URL-safe base64.
const TOKEN_BYTES: usize = 32;

/// How long a stream that sent its close waits for the client's reply before it drops the
/// connection.
const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// The largest message a client may send. A stream takes no input, so this only bounds
/// what a client can make the mount buffer.
const MAX_INBOUND: usize = 4096;

/// How long each upstream read waits for a new event, and so how long the host keeps one
/// request open before answering empty.
const POLL_WAIT: Duration = Duration::from_secs(30);

/// The close reason when the mount left the room. A close reason is at most 123 bytes.
const LEFT: &str = "the mount left this room";

/// The close reason when the connection's membership is gone but the host answers: the room
/// was left, or the participant was expired or reset while connected.
const REVOKED: &str = "this mount is no longer a member of this room";

/// The close reason when the room cannot be read.
const UNREACHABLE: &str = "the efference host is unreachable, so room posts are not being read";

/// A mount's follow streams, shared by every clone of its participant. The server is bound
/// on first use.
#[derive(Default)]
pub(crate) struct Streams {
    server: tokio::sync::OnceCell<Server>,
}

impl Streams {
    /// `room`'s follow URL, `ws://127.0.0.1:<port>/<token>?since=<cursor>`. The first call
    /// binds the server, which reads the room through `participant`'s host client. `since`
    /// is the cursor the caller's history page ended at; without it the stream starts at
    /// the room's current head.
    pub(crate) async fn url(
        &self,
        participant: &Arc<Participant>,
        room: &str,
        since: Option<u64>,
    ) -> Result<String> {
        let server = self
            .server
            .get_or_try_init(|| async { Server::bind(participant) })
            .await?;
        let token = server.routes.token(room);
        Ok(match since {
            Some(since) => format!("ws://127.0.0.1:{}/{token}?since={since}", server.port),
            None => format!("ws://127.0.0.1:{}/{token}", server.port),
        })
    }

    /// The mount left `room`: close that room's connections. A later connection is
    /// refused by the handshake's membership check, so the token stays minted.
    pub(crate) fn close(&self, room: &str) {
        if let Some(server) = self.server.get() {
            server.routes.close(room);
        }
    }
    /// The combined Monitor's URL: `ws://127.0.0.1:<port>/<token>`. One connection carries
    /// the mount's direct messages and every joined room's new posts (docs/rooms.md). The
    /// token is minted once per mount's server, so repeated `follow` calls return the same
    /// URL.
    pub(crate) async fn monitor_url(&self, participant: &Arc<Participant>) -> Result<String> {
        let server = self
            .server
            .get_or_try_init(|| async { Server::bind(participant) })
            .await?;
        let token = server.routes.monitor_token();
        Ok(format!("ws://127.0.0.1:{}/{token}", server.port))
    }
}

/// The bound server.
struct Server {
    port: u16,
    routes: Arc<Routes>,
    /// Shut down when the mount drops its streams, which ends every connection.
    swansong: Swansong,
}

impl Server {
    /// Bind `127.0.0.1:0` and serve. The listener is bound here rather than by the server
    /// builder so its port is known without awaiting the server's handle, whose wait is
    /// not `Send` and so cannot sit inside a tool call.
    fn bind(participant: &Arc<Participant>) -> Result<Self> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .context("binding the room stream server on 127.0.0.1")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let routes = Arc::new(Routes {
            client: participant.client()?,
            participant: Arc::downgrade(participant),
            tokens: Mutex::default(),
            signals: Mutex::default(),
            monitor: Mutex::default(),
        });
        let swansong = Swansong::new();
        // The token is the credential: a page without it is granted no access by opening
        // the socket, so the handshake's origin is not what admits it.
        let upgrade = WebSocket::new(follow)
            .allow_any_origin()
            .with_protocol_config(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_INBOUND))
                    .max_frame_size(Some(MAX_INBOUND)),
            )
            .required();
        trillium_tokio::config()
            // The mount's process owns its signals; this server ends with it.
            .without_signals()
            .with_swansong(swansong.clone())
            .listeners()
            .bind_server(listener)
            .spawn((route(Arc::clone(&routes)), upgrade));
        Ok(Self {
            port,
            routes,
            swansong,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.swansong.shut_down());
    }
}

/// What the server's handler reads: the host client, the mount whose membership each
/// connection checks, and each token's room.
struct Routes {
    client: Client,
    participant: Weak<Participant>,
    tokens: Mutex<HashMap<String, String>>,
    /// One leave signal per room, so a leave closes that room's connections.
    signals: Mutex<HashMap<String, broadcast::Sender<()>>>,
    /// The combined Monitor's token, minted on the first URL request. `None` until then,
    /// so a stray path cannot claim it.
    monitor: Mutex<Option<String>>,
}

impl Routes {
    fn tokens(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn signals(&self) -> MutexGuard<'_, HashMap<String, broadcast::Sender<()>>> {
        self.signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `room`'s token: the one already minted for it, else a new one.
    fn token(&self, room: &str) -> String {
        let mut tokens = self.tokens();
        if let Some((token, _)) = tokens.iter().find(|(_, minted)| minted.as_str() == room) {
            return token.clone();
        }
        let token = random_token();
        tokens.insert(token.clone(), room.to_string());
        token
    }

    /// The combined Monitor's token, minted on first use and reused.
    fn monitor_token(&self) -> String {
        let mut held = self
            .monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.get_or_insert_with(random_token).clone()
    }

    /// Whether `token` is this mount's combined Monitor token.
    fn is_monitor(&self, token: &str) -> bool {
        self.monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref()
            == Some(token)
    }

    /// `token`'s room, when it names a per-room stream.
    fn room_for(&self, token: &str) -> Option<String> {
        self.tokens().get(token).cloned()
    }

    /// The leave signal for `room`, made at the first connection.
    fn signal(&self, room: &str) -> broadcast::Sender<()> {
        self.signals()
            .entry(room.to_string())
            .or_insert_with(|| broadcast::channel(1).0)
            .clone()
    }

    /// Close `room`'s connections.
    fn close(&self, room: &str) {
        if let Some(sender) = self.signals().get(room) {
            let _ = sender.send(());
        }
    }
}
/// A random 256-bit URL-safe token: the credential a stream path carries.
fn random_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What a connection asked for: one room's follow, or the combined Monitor.
enum StreamRoute {
    Room(Following),
    Monitor(Monitoring),
}

/// A combined Monitor connection: the participant it reads as, and the host client. Its
/// room sources are reconciled as the mount joins and leaves (docs/rooms.md).
struct Monitoring {
    client: Client,
    /// The participant id the connection reads as.
    id: String,
    /// Resolves after each explicit join or leave; an error means the mount is gone.
    memberships: tokio::sync::watch::Receiver<u64>,
}

/// A connection's room and cursor, carried from the route to the upgrade.
struct Following {
    client: Client,
    /// The participant id the connection reads as.
    id: String,
    room: String,
    /// Where to resume; `None` starts at the room's head.
    since: Option<u64>,
    /// Fires when the mount leaves the room.
    left: broadcast::Receiver<()>,
}

/// The handler in front of the upgrade: a path without a matching stream is a 404, a
/// handshake from a non-member is a 403, and a matching member is passed on to the
/// upgrade with its cursor.
fn route(routes: Arc<Routes>) -> impl trillium::Handler {
    move |conn: Conn| {
        let routes = Arc::clone(&routes);
        async move {
            let token = conn.path().trim_start_matches('/');
            // The combined Monitor: one mount-wide token, no room and no cursor. Its
            // handshake checks only that the participant is live; each room source is
            // checked when it reads.
            if routes.is_monitor(token) {
                let Some(participant) = routes.participant.upgrade() else {
                    return conn.with_status(Status::NotFound).halt();
                };
                let Ok(id) = participant.id().await else {
                    return conn.with_status(Status::ServiceUnavailable).halt();
                };
                return conn.with_state(StreamRoute::Monitor(Monitoring {
                    client: routes.client.clone(),
                    id,
                    memberships: participant.membership_watch(),
                }));
            }
            let Some(room) = routes.room_for(token) else {
                return conn.with_status(Status::NotFound).halt();
            };
            let Ok(since) = since(conn.querystring()) else {
                return conn.with_status(Status::BadRequest).halt();
            };
            let Some(participant) = routes.participant.upgrade() else {
                return conn.with_status(Status::NotFound).halt();
            };
            let id = match member(&routes.client, &participant, &room).await {
                Ok(Some(id)) => id,
                Ok(None) => return conn.with_status(Status::Forbidden).halt(),
                Err(_) => return conn.with_status(Status::ServiceUnavailable).halt(),
            };
            let left = routes.signal(&room).subscribe();
            conn.with_state(StreamRoute::Room(Following {
                client: routes.client.clone(),
                id,
                room,
                since,
                left,
            }))
        }
    }
}

/// The `since` query value. A malformed one is the caller's error; an absent one starts at
/// the head.
fn since(query: &str) -> Result<Option<u64>> {
    for (name, value) in trillium_client::url::form_urlencoded::parse(query.as_bytes()) {
        if name == "since" {
            return value
                .parse()
                .map(Some)
                .map_err(|_| anyhow::anyhow!("`since` is not a cursor: {value}"));
        }
    }
    Ok(None)
}

/// The participant id to read `room` with, when the host lists it as a member; `Ok(None)`
/// when it does not. A failed listing re-registers once: the host may have restarted or
/// expired the mount while it was quiet, and the mount's next call would register anyway.
async fn member(
    client: &Client,
    participant: &Arc<Participant>,
    room: &str,
) -> Result<Option<String>> {
    let id = participant.id().await?;
    match client.room_participant_rooms(&id).await {
        Ok(rooms) => Ok(rooms.iter().any(|known| known == room).then_some(id)),
        Err(_) => {
            let id = participant.reregister().await?;
            let rooms = client.room_participant_rooms(&id).await?;
            Ok(rooms.iter().any(|known| known == room).then_some(id))
        }
    }
}

/// How a connection's stream ends.
enum Close {
    /// The mount left the room: 1000.
    Left,
    /// The mount's membership is gone while the host answers: 1000, with `REVOKED`.
    Revoked,
    /// The room could not be read: 1011.
    Unreachable,
}

/// A stream connection, dispatched to the room follow or combined Monitor its path asked
/// for. The client's frames are read only to answer its pings and hear its close.
async fn follow(mut conn: WebSocketConn) {
    match conn.take_state::<StreamRoute>() {
        Some(StreamRoute::Room(following)) => follow_room(conn, following).await,
        Some(StreamRoute::Monitor(monitoring)) => follow_monitor(conn, monitoring).await,
        None => {}
    }
}

/// Whether the mount has signalled a leave that this connection has not read. A leave
/// signals twice, before and after the host drops the membership, and the second leaves a
/// receiver that read neither lagging.
fn has_left(left: &mut broadcast::Receiver<()>) -> bool {
    use broadcast::error::TryRecvError;
    matches!(left.try_recv(), Ok(()) | Err(TryRecvError::Lagged(_)))
}

/// One room's follow: each new event as one text frame, until the client closes, the mount
/// leaves, or the host cannot be read.
async fn follow_room(mut conn: WebSocketConn, following: Following) {
    let Following {
        client,
        id,
        room,
        since,
        mut left,
    } = following;
    let Ok(mut cursor) = (match since {
        Some(since) => Ok(since),
        None => head(&client, &id, &room).await,
    }) else {
        close(&mut conn, CloseCode::Error, UNREACHABLE).await;
        return;
    };
    let ending = loop {
        let polled = client.room_participant_messages(
            &id,
            &room,
            HistoryWindow {
                since: Some(cursor),
                limit: Some(HISTORY_MAX),
                wait: Some(POLL_WAIT),
                // A follow is for what others post; the mount's own text is not news to
                // it (docs/rooms.md). Explicit history still shows it.
                exclude_self: true,
            },
        );
        tokio::pin!(polled);
        tokio::select! {
            inbound = conn.next() => match inbound {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
            _ = left.recv() => break Close::Left,
            answer = &mut polled => match answer {
                Ok(page) => {
                    for event in &page.events {
                        if conn.send_string(event.line()).await.is_err() {
                            return;
                        }
                    }
                    cursor = page.next;
                }
                // A leave that fired while this read was already failing is a leave, not a
                // membership revoked behind the mount's back.
                Err(_) => {
                    break if has_left(&mut left) {
                        Close::Left
                    } else {
                        lost(&client, &id, &room).await
                    };
                }
            },
        }
    };
    let (code, reason) = match ending {
        Close::Left => (CloseCode::Normal, LEFT),
        Close::Revoked => (CloseCode::Normal, REVOKED),
        Close::Unreachable => (CloseCode::Error, UNREACHABLE),
    };
    close(&mut conn, code, reason).await;
}

/// The combined Monitor: the mount's direct messages and every joined room's new posts on
/// one connection, each with a source label (docs/rooms.md). Room sources start at each
/// room's head on connect and are reconciled as the mount joins and leaves; the inbox is
/// the same FIFO `wait` reads, so a message goes to whichever asked first. Teardown aborts
/// the sources and never drains the inbox, so closing a Monitor takes no queued message; a
/// take already in flight can still be lost, which is the at-most-once handoff boundary.
/// The connection closes with 1011 when the inbox source or a still-joined room source
/// cannot read the participant or host, so a client is never left on a silent socket.
async fn follow_monitor(mut conn: WebSocketConn, monitoring: Monitoring) {
    let Monitoring {
        client,
        id,
        mut memberships,
    } = monitoring;
    // Mark the counter seen before the snapshot: a join or leave during setup then still
    // fires `changed` and is reconciled, instead of being swallowed by the mark.
    memberships.borrow_and_update();
    let Ok(rooms) = client.room_participant_rooms(&id).await else {
        close(&mut conn, CloseCode::Error, UNREACHABLE).await;
        return;
    };
    let (frames, mut rx) = tokio::sync::mpsc::channel::<String>(64);
    // Room sources report a terminal read failure here. The sender is held for the
    // connection's life, so a channel close means teardown, not that the last room left.
    let (faults, mut faults_rx) = tokio::sync::mpsc::channel::<String>(16);
    let mut tasks: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    for room in rooms {
        // A room joined before this connection starts at its head: room history remains
        // the catch-up (docs/rooms.md).
        let Ok(cursor) = head(&client, &id, &room).await else {
            continue;
        };
        let task = spawn_room(
            client.clone(),
            id.clone(),
            room.clone(),
            cursor,
            frames.clone(),
            faults.clone(),
        );
        tasks.insert(room, task);
    }
    let mut inbox = spawn_inbox(client.clone(), id.clone(), frames.clone());
    let ending = loop {
        tokio::select! {
            inbound = conn.next() => match inbound {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
                Some(Ok(_)) => continue,
            },
            frame = rx.recv() => match frame {
                Some(frame) => {
                    if conn.send_string(frame).await.is_err() {
                        break None;
                    }
                }
                None => break None,
            },
            changed = memberships.changed() => {
                if changed.is_err() {
                    break None;
                }
                reconcile(&client, &id, &mut tasks, &frames, &faults).await;
            },
            fault = faults_rx.recv() => match fault {
                Some(room) => {
                    // A room source that failed while the room is still joined is a
                    // terminal read failure, so close rather than leave the client on a
                    // quiet connection. A room the mount left is the reconciler's to remove
                    // (it re-reads the memberships and drops the source), and a lost
                    // participant ends through the inbox source.
                    match client.room_participant_rooms(&id).await {
                        Ok(joined) if joined.iter().any(|known| known == &room) => {
                            break Some((CloseCode::Error, UNREACHABLE));
                        }
                        Ok(_) => {}
                        Err(_) => break Some((CloseCode::Error, UNREACHABLE)),
                    }
                }
                // Defensive: the sender is held above, so only teardown closes the channel.
                None => break None,
            },
            ended = &mut inbox => {
                // The inbox source is the Monitor's long-lived source: if it returns on its
                // own, the connection ends rather than waiting silently for room frames.
                break match ended {
                    Ok(InboxEnd::Lost) | Err(_) => Some((CloseCode::Error, UNREACHABLE)),
                    Ok(InboxEnd::Closed) => None,
                };
            }
        }
    };
    for task in tasks.into_values() {
        task.abort();
    }
    inbox.abort();
    if let Some((code, reason)) = ending {
        close(&mut conn, code, reason).await;
    }
}

/// One room's source on a combined Monitor: each new event as a `room <name>: …` frame,
/// distinct from the inbox's `direct from …`.
fn spawn_room(
    client: Client,
    id: String,
    room: String,
    mut cursor: u64,
    frames: tokio::sync::mpsc::Sender<String>,
    faults: tokio::sync::mpsc::Sender<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let polled = client.room_participant_messages(
                &id,
                &room,
                HistoryWindow {
                    since: Some(cursor),
                    limit: Some(HISTORY_MAX),
                    wait: Some(POLL_WAIT),
                    exclude_self: true,
                },
            );
            match polled.await {
                Ok(page) => {
                    for event in &page.events {
                        if frames
                            .send(format!("room {room}: {}", event.line()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    cursor = page.next;
                }
                // A left room, a reset participant, or an unreadable host. Report the room
                // rather than exiting quietly: the Monitor asks whether the mount still
                // holds it, closes if so, and lets the reconciler remove a room it left.
                Err(_) => {
                    let _ = faults.send(room).await;
                    return;
                }
            }
        }
    })
}

/// Why the inbox source returned: the parent stopped receiving, or the participant or host
/// can no longer be read.
enum InboxEnd {
    /// The parent dropped the receiver; the connection is already ending. Defensive: the
    /// parent holds the receiver for the connection's life, so this is only reached while
    /// the monitor's own future is being torn down.
    Closed,
    /// The participant or host is gone, so the Monitor must close.
    Lost,
}

/// The inbox source: hold a non-destructive read open, take only when it answered
/// non-empty, and send each message as a `direct from …` frame. The long peek keeps an
/// abandoned take rare; the take is what makes this one FIFO shared with `wait`
/// (docs/rooms.md). A read that fails means the participant or host is gone, which the
/// Monitor's loop must see so it can close the socket.
fn spawn_inbox(
    client: Client,
    id: String,
    frames: tokio::sync::mpsc::Sender<String>,
) -> tokio::task::JoinHandle<InboxEnd> {
    tokio::spawn(async move {
        loop {
            let Ok(peek) = client.room_participant_peek(&id, Some(POLL_WAIT)).await else {
                return InboxEnd::Lost;
            };
            if peek.messages.is_empty() {
                continue;
            }
            let Ok(taken) = client.room_participant_direct(&id, None).await else {
                return InboxEnd::Lost;
            };
            for message in taken.messages {
                if frames.send(message.line()).await.is_err() {
                    return InboxEnd::Closed;
                }
            }
        }
    })
}

/// Re-read the mount's memberships after a join or leave: drop sources for rooms it left
/// and start sources for rooms it joined, each at the room's head.
async fn reconcile(
    client: &Client,
    id: &str,
    tasks: &mut HashMap<String, tokio::task::JoinHandle<()>>,
    frames: &tokio::sync::mpsc::Sender<String>,
    faults: &tokio::sync::mpsc::Sender<String>,
) {
    let Ok(joined) = client.room_participant_rooms(id).await else {
        return;
    };
    tasks.retain(|room, task| {
        let keep = joined.iter().any(|known| known == room);
        if !keep {
            task.abort();
        }
        keep
    });
    for room in joined {
        if tasks.contains_key(&room) {
            continue;
        }
        let Ok(cursor) = head(client, id, &room).await else {
            continue;
        };
        let task = spawn_room(
            client.clone(),
            id.to_string(),
            room.clone(),
            cursor,
            frames.clone(),
            faults.clone(),
        );
        tasks.insert(room, task);
    }
}

/// Why a follow read stopped answering: the host lists the participant without the room, so
/// the membership is gone; or the host cannot be read at all. A listing that still includes
/// the room means the read failed for another reason, which is reported as unreadable.
async fn lost(client: &Client, id: &str, room: &str) -> Close {
    match client.room_participant_rooms(id).await {
        Ok(rooms) if !rooms.iter().any(|known| known == room) => Close::Revoked,
        _ => Close::Unreachable,
    }
}

/// The room's newest retained cursor, read page by page without leaving anything for the
/// socket to send: catch-up is the caller's `history` call, and the stream starts at the
/// head the page it came with ended at.
async fn head(client: &Client, id: &str, room: &str) -> Result<u64> {
    let mut since = None;
    loop {
        let page = client
            .room_participant_messages(
                id,
                room,
                HistoryWindow {
                    since,
                    limit: Some(HISTORY_MAX),
                    wait: None,
                    exclude_self: false,
                },
            )
            .await?;
        if !page.truncated {
            return Ok(page.next);
        }
        since = Some(page.next);
    }
}

/// Send a close and wait out [`CLOSE_GRACE`] for the client's reply.
async fn close(conn: &mut WebSocketConn, code: CloseCode, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    if conn.send(Message::Close(Some(frame))).await.is_err() {
        return;
    }
    // The client answers a close with its own; the connection drops after it, or after
    // the grace period.
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while let Some(Ok(message)) = conn.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
}
